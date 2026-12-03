use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use utterpipe::audio::RegisteredAudioFormat;
use utterpipe::client::SynthesisTracker;
use utterpipe::framing::{Frame, FrameKind, Limits, read_frame, write_frame};
use utterpipe::json::parse_object;
use utterpipe::message::{
    AcceptedResult, AudioDelivery, Capability, DeliveryMode, Event, HelloResult, Request, Response,
    RuntimeInitializeResult, valid_slug,
};
use utterpipe::schema::verify_utterance_schema_digest;
use utterpipe::{UTTERANCE_SCHEMA_PROFILE, v2};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Delivery {
    Complete,
    Incremental,
    Both,
}

#[derive(Parser, Debug)]
#[command(
    name = "utterpipe-conformance",
    version,
    about = "Run UtterPipe smoke conformance (v1, or v2 with --major 2)"
)]
struct Cli {
    /// Provider executable to spawn directly.
    #[arg(long)]
    provider: PathBuf,
    /// Slug expected in the provider handshake.
    #[arg(long)]
    expected_provider: String,
    /// Provider options as one JSON object.
    #[arg(long, default_value = "{}")]
    provider_options_json: String,
    /// Existing provider data root; must be supplied with --cache-dir.
    #[arg(long, requires = "cache_dir")]
    data_dir: Option<PathBuf>,
    /// Existing provider cache root; must be supplied with --data-dir.
    #[arg(long, requires = "data_dir")]
    cache_dir: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = Delivery::Complete)]
    delivery: Delivery,
    #[arg(long, default_value_t = 5_000)]
    timeout_ms: u64,
    /// Protocol major to test: 1, or 2 (the SPEC-V2 draft).
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=2))]
    major: u32,
    /// v2: synthesis slots to request (default: the advertised maximum).
    #[arg(long)]
    slots: Option<u32>,
    /// Extra arguments for the provider's `protocol --stdio` command.
    #[arg(long = "provider-arg", allow_hyphen_values = true)]
    provider_args: Vec<String>,
}

#[tokio::main]
async fn main() {
    if let Err(error) = execute(Cli::parse()).await {
        eprintln!("conformance failed: {error}");
        std::process::exit(1);
    }
}

async fn execute(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let provider_options: Value = serde_json::from_str(&cli.provider_options_json)?;
    if !provider_options.is_object() {
        return Err("--provider-options-json must contain one JSON object".into());
    }
    if cli.major == 2 {
        return execute_v2(&cli, provider_options).await;
    }
    if matches!(cli.delivery, Delivery::Complete | Delivery::Both) {
        run_delivery(&cli, provider_options.clone(), DeliveryMode::Complete).await?;
        println!("PASS complete delivery");
    }
    if matches!(cli.delivery, Delivery::Incremental | Delivery::Both) {
        run_delivery(&cli, provider_options, DeliveryMode::Incremental).await?;
        println!("PASS incremental delivery");
    }
    println!("UtterPipe v1 smoke conformance passed");
    Ok(())
}

struct Provider {
    child: Child,
    input: ChildStdin,
    /// Taken by the v2 checks, which read it on their own task.
    output: Option<ChildStdout>,
    stderr_task: tokio::task::JoinHandle<Vec<u8>>,
    timeout: Duration,
}

impl Provider {
    async fn spawn(
        path: &PathBuf,
        extra: &[String],
        timeout: Duration,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut child = Command::new(path)
            .arg("protocol")
            .arg("--stdio")
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().ok_or("provider stdin was not piped")?;
        let output = child.stdout.take().ok_or("provider stdout was not piped")?;
        let mut stderr = child.stderr.take().ok_or("provider stderr was not piped")?;
        let stderr_task = tokio::spawn(async move {
            let mut retained = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                match stderr.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        let remaining = 65_536_usize.saturating_sub(retained.len());
                        retained.extend_from_slice(&buffer[..count.min(remaining)]);
                    }
                }
            }
            retained
        });
        Ok(Self {
            child,
            input,
            output: Some(output),
            stderr_task,
            timeout,
        })
    }

    async fn send(&mut self, request: &Request) -> Result<(), Box<dyn std::error::Error>> {
        tokio::time::timeout(
            self.timeout,
            write_frame(&mut self.input, &request.to_frame()?, Limits::default()),
        )
        .await??;
        Ok(())
    }

    async fn next(&mut self) -> Result<Frame, Box<dyn std::error::Error>> {
        let limits = Limits {
            max_audio_bytes: 1_048_576,
            ..Limits::default()
        };
        tokio::time::timeout(
            self.timeout,
            read_frame(
                self.output.as_mut().ok_or("provider output was taken")?,
                limits,
            ),
        )
        .await??
        .ok_or_else(|| "provider exited before sending a required frame".into())
    }

    async fn response(&mut self, id: &str) -> Result<Response, Box<dyn std::error::Error>> {
        let frame = self.next().await?;
        if frame.kind != FrameKind::Control {
            return Err("expected a control response".into());
        }
        let response = Response::parse(&frame.payload)?;
        if response.id != id {
            return Err(format!("expected response {id}, got {}", response.id).into());
        }
        Ok(response)
    }

    async fn shutdown(mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.send(&Request::new("shutdown", "session.shutdown", json!({}))?)
            .await?;
        let response = self.response("shutdown").await?;
        let accepted = result_as::<AcceptedResult>(response)?;
        if !accepted.accepted {
            return Err("shutdown did not return accepted=true".into());
        }
        self.exit().await
    }

    /// Closes stdin and waits for a clean exit.
    async fn exit(self) -> Result<(), Box<dyn std::error::Error>> {
        let Self {
            mut child,
            input,
            stderr_task,
            timeout,
            ..
        } = self;
        drop(input);
        let status = tokio::time::timeout(timeout, child.wait()).await??;
        let diagnostics = stderr_task.await.unwrap_or_default();
        if !status.success() {
            return Err(format!(
                "provider exited {status}; diagnostics: {}",
                String::from_utf8_lossy(&diagnostics)
            )
            .into());
        }
        Ok(())
    }
}

fn roots(
    cli: &Cli,
) -> Result<(Option<tempfile::TempDir>, PathBuf, PathBuf), Box<dyn std::error::Error>> {
    match (cli.data_dir.as_ref(), cli.cache_dir.as_ref()) {
        (Some(data), Some(cache)) => {
            if !data.is_absolute() || !cache.is_absolute() {
                return Err("--data-dir and --cache-dir must be absolute".into());
            }
            Ok((None, data.clone(), cache.clone()))
        }
        (None, None) => {
            let temporary = tempfile::tempdir()?;
            let (data, cache) = (
                temporary.path().join("data"),
                temporary.path().join("cache"),
            );
            Ok((Some(temporary), data, cache))
        }
        _ => Err("--data-dir and --cache-dir must be supplied together".into()),
    }
}

async fn execute_v2(cli: &Cli, provider_options: Value) -> Result<(), Box<dyn std::error::Error>> {
    let modes = match cli.delivery {
        Delivery::Complete => vec![DeliveryMode::Complete],
        Delivery::Incremental => vec![DeliveryMode::Incremental],
        Delivery::Both => vec![DeliveryMode::Complete, DeliveryMode::Incremental],
    };
    for mode in modes {
        let (_temporary, data_dir, cache_dir) = roots(cli)?;
        let timeout = Duration::from_millis(cli.timeout_ms);
        let config = v2::conformance::Config {
            expected_provider: cli.expected_provider.clone(),
            provider_options: provider_options.clone(),
            data_dir,
            cache_dir,
            delivery: mode,
            timeout,
            slots: cli.slots,
            text: v2::conformance::SHORT_TEXT.into(),
            long_text: v2::conformance::LONG_TEXT.into(),
        };
        let mut provider = Provider::spawn(&cli.provider, &cli.provider_args, timeout).await?;
        let report = v2::conformance::run(
            provider.output.take().ok_or("provider output was taken")?,
            &mut provider.input,
            &config,
        )
        .await
        .map_err(|error| format!("{mode:?} delivery: {error}"))?;
        for line in report {
            println!("{line} ({mode:?})");
        }
        provider.exit().await?;
        println!("PASS {mode:?} delivery: provider exited after shutdown");
    }
    println!("UtterPipe v2 smoke conformance passed");
    Ok(())
}

async fn run_delivery(
    cli: &Cli,
    provider_options: Value,
    delivery: DeliveryMode,
) -> Result<(), Box<dyn std::error::Error>> {
    let timeout = Duration::from_millis(cli.timeout_ms);
    let temporary;
    let (data_dir, cache_dir) = match (cli.data_dir.as_ref(), cli.cache_dir.as_ref()) {
        (Some(data), Some(cache)) => {
            if !data.is_absolute() || !cache.is_absolute() {
                return Err("--data-dir and --cache-dir must be absolute".into());
            }
            (data.clone(), cache.clone())
        }
        (None, None) => {
            temporary = tempfile::tempdir()?;
            (
                temporary.path().join("data"),
                temporary.path().join("cache"),
            )
        }
        _ => return Err("--data-dir and --cache-dir must be supplied together".into()),
    };
    let mut provider = Provider::spawn(&cli.provider, &cli.provider_args, timeout).await?;

    provider
        .send(&Request::new(
            "hello",
            "protocol.hello",
            json!({
                "protocol":"utterpipe.tts","versions":[1],"expected_provider":cli.expected_provider,
                "session":"runtime","utterance_schema_profiles":[UTTERANCE_SCHEMA_PROFILE],
                "host":{"name":"utterpipe-conformance","version":env!("CARGO_PKG_VERSION")}
            }),
        )?)
        .await?;
    let hello = result_as::<HelloResult>(provider.response("hello").await?)?;
    validate_hello(&hello, &cli.expected_provider)?;
    semver::Version::parse(&hello.provider.version)
        .map_err(|_| "provider product version is not SemVer 2.0")?;
    let formats: &[&str] = match delivery {
        DeliveryMode::Complete => &[
            "audio/flac",
            "audio/aac",
            "audio/ogg;codecs=opus",
            "audio/mpeg",
            "audio/wav;codec=pcm_s16le",
        ],
        DeliveryMode::Incremental => &[
            "audio/flac",
            "audio/aac",
            "audio/ogg;codecs=opus",
            "audio/mpeg",
            "audio/pcm;codec=pcm_s16le",
        ],
    };
    let offers: Vec<AudioDelivery> = formats
        .iter()
        .map(|format| AudioDelivery {
            mode: delivery,
            format: (*format).into(),
        })
        .filter(|candidate| hello.audio_deliveries.contains(candidate))
        .collect();
    if offers.is_empty() {
        return Err(
            format!("provider does not advertise a registered {delivery:?} delivery").into(),
        );
    }
    provider
        .send(&Request::new(
            "init",
            "session.initialize",
            json!({
                "data_dir":data_dir,"cache_dir":cache_dir,"provider_options":provider_options,
                "limits":{"max_text_code_points":500,"max_audio_bytes":1048576,"synthesis_timeout_ms":timeout.as_millis() as u64},
                "accepted_audio_deliveries":offers
            }),
        )?)
        .await?;
    let initialized = result_as::<RuntimeInitializeResult>(provider.response("init").await?)?;
    if !initialized.ready
        || initialized.audio_deliveries.is_empty()
        || initialized
            .audio_deliveries
            .iter()
            .any(|candidate| candidate.mode != delivery || !offers.contains(candidate))
        || initialized.audio_deliveries.windows(2).any(|pair| {
            offers.iter().position(|item| item == &pair[0])
                >= offers.iter().position(|item| item == &pair[1])
        })
    {
        return Err("provider returned an invalid initialization result".into());
    }
    verify_utterance_schema_digest(
        &initialized.utterance_options_schema,
        &initialized.utterance_options_schema_digest,
    )?;
    let fixed_names = hello.provider_options_schema["properties"]
        .as_object()
        .ok_or("provider options schema omitted properties")?;
    let utterance_names = initialized.utterance_options_schema["properties"]
        .as_object()
        .ok_or("utterance options schema omitted properties")?;
    if utterance_names
        .keys()
        .any(|name| fixed_names.contains_key(name))
    {
        return Err("fixed and utterance option schemas overlap at the top level".into());
    }

    let selected = initialized.audio_deliveries[0].clone();
    provider
        .send(&Request::new(
            "synth",
            "synthesis.start",
            json!({"text":"UtterPipe conformance.","audio_delivery":selected,"utterance_options":{}}),
        )?)
        .await?;
    let mut tracker = SynthesisTracker::new_for_format("synth", 1_048_576, selected.format);
    while !tracker.is_done() {
        let frame = provider.next().await?;
        match frame.kind {
            FrameKind::Audio => tracker.accept_audio(&frame)?,
            FrameKind::Control => {
                let object = parse_object(&frame.payload)?;
                match object.get("kind").and_then(Value::as_str) {
                    Some("event") => tracker.accept_event(&Event::parse(&frame.payload)?)?,
                    Some("response") => {
                        tracker.accept_response(&Response::parse(&frame.payload)?)?
                    }
                    _ => return Err("provider emitted an invalid control envelope".into()),
                }
            }
        }
    }
    provider.shutdown().await
}

fn result_as<T: serde::de::DeserializeOwned>(
    response: Response,
) -> Result<T, Box<dyn std::error::Error>> {
    let result = response
        .outcome
        .map_err(|error| format!("provider returned {}: {}", error.code, error.message))?;
    Ok(serde_json::from_value(result)?)
}

fn validate_hello(
    hello: &HelloResult,
    expected_provider: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if hello.protocol != "utterpipe.tts"
        || hello.version != 1
        || hello.framing != "UTP1"
        || hello.provider.slug != expected_provider
        || !valid_slug(&hello.provider.slug)
        || hello.utterance_schema_profile != UTTERANCE_SCHEMA_PROFILE
        || !hello
            .capabilities
            .iter()
            .any(|item| item == Capability::SYNTHESIS)
    {
        return Err("provider hello violates mandatory v1 identity or capabilities".into());
    }
    if has_duplicates(&hello.capabilities)
        || has_duplicates(&hello.audio_deliveries)
        || !hello
            .audio_deliveries
            .iter()
            .any(|item| item.mode == DeliveryMode::Complete)
        || hello.audio_deliveries.iter().any(|delivery| {
            RegisteredAudioFormat::parse(&delivery.format).is_none_or(|format| {
                match delivery.mode {
                    DeliveryMode::Complete => !format.supports_complete(),
                    DeliveryMode::Incremental => !format.supports_incremental(),
                }
            })
        })
    {
        return Err("provider hello contains invalid audio delivery pairs".into());
    }
    validate_fixed_schema(&hello.provider_options_schema, false)?;
    validate_fixed_schema(&hello.management_options_schema, true)?;
    let has_catalog_capability = hello
        .capabilities
        .iter()
        .any(|item| item == Capability::CATALOG);
    let catalogs_declared = !hello.catalogs.is_empty();
    let has_import_capability = hello
        .capabilities
        .iter()
        .any(|item| item == Capability::ASSET_IMPORT);
    let import_kinds_declared = !hello.import_kinds.is_empty();
    if hello.catalogs.len() > 32
        || hello.import_kinds.len() > 16
        || has_catalog_capability != catalogs_declared
        || has_import_capability != import_kinds_declared
    {
        return Err("provider hello contains inconsistent descriptors".into());
    }
    Ok(())
}

fn validate_fixed_schema(
    schema: &Value,
    management: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if serde_json::to_vec(schema)?.len() > 262_144 {
        return Err("fixed provider-options schema exceeds its byte limit".into());
    }
    let root = schema
        .as_object()
        .ok_or("fixed provider-options schema must be an object")?;
    if root.get("$schema").and_then(Value::as_str)
        != Some("https://json-schema.org/draft/2020-12/schema")
        || root.get("type").and_then(Value::as_str) != Some("object")
        || root.get("additionalProperties").and_then(Value::as_bool) != Some(false)
        || !root.get("properties").is_some_and(Value::is_object)
        || management
            && (root
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|required| !required.is_empty())
                || root
                    .get("minProperties")
                    .and_then(Value::as_u64)
                    .is_some_and(|minimum| minimum > 0))
    {
        return Err("fixed provider-options schema has an invalid closed root".into());
    }
    Ok(())
}

fn has_duplicates<T: PartialEq>(items: &[T]) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(index, item)| items[..index].contains(item))
}
