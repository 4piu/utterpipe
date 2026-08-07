use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use utterpipe::client::SynthesisTracker;
use utterpipe::framing::{Frame, FrameKind, Limits, read_frame, write_frame};
use utterpipe::json::parse_object;
use utterpipe::message::{
    AcceptedResult, DeliveryMode, Event, HelloResult, InitializeResult, Request, Response,
};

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
    about = "Run UtterPipe v1 smoke conformance"
)]
struct Cli {
    /// Provider executable to spawn directly.
    #[arg(long)]
    provider: PathBuf,
    /// Slug expected in the provider handshake.
    #[arg(long)]
    expected_provider: String,
    /// Model selected for runtime initialization.
    #[arg(long)]
    model_id: String,
    /// Voice selected for runtime initialization.
    #[arg(long)]
    voice_id: String,
    /// Provider options as one JSON object.
    #[arg(long, default_value = "{}")]
    options_json: String,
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
}

#[tokio::main]
async fn main() {
    if let Err(error) = execute(Cli::parse()).await {
        eprintln!("conformance failed: {error}");
        std::process::exit(1);
    }
}

async fn execute(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let options: Value = serde_json::from_str(&cli.options_json)?;
    if !options.is_object() {
        return Err("--options-json must contain one JSON object".into());
    }
    if matches!(cli.delivery, Delivery::Complete | Delivery::Both) {
        run_delivery(&cli, options.clone(), DeliveryMode::Complete).await?;
        println!("PASS complete delivery");
    }
    if matches!(cli.delivery, Delivery::Incremental | Delivery::Both) {
        run_delivery(&cli, options, DeliveryMode::Incremental).await?;
        println!("PASS incremental delivery");
    }
    println!("UtterPipe v1 smoke conformance passed");
    Ok(())
}

struct Provider {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    stderr_task: tokio::task::JoinHandle<Vec<u8>>,
    timeout: Duration,
}

impl Provider {
    async fn spawn(path: &PathBuf, timeout: Duration) -> Result<Self, Box<dyn std::error::Error>> {
        let mut child = Command::new(path)
            .arg("protocol")
            .arg("--stdio")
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
            output,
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
        tokio::time::timeout(self.timeout, read_frame(&mut self.output, limits))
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
        drop(self.input);
        let status = tokio::time::timeout(self.timeout, self.child.wait()).await??;
        let diagnostics = self.stderr_task.await.unwrap_or_default();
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

async fn run_delivery(
    cli: &Cli,
    options: Value,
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
    let mut provider = Provider::spawn(&cli.provider, timeout).await?;

    provider
        .send(&Request::new(
            "hello",
            "protocol.hello",
            json!({
                "protocol":"utterpipe.tts","versions":[1],"expected_provider":cli.expected_provider,
                "session":"runtime","host":{"name":"utterpipe-conformance","version":env!("CARGO_PKG_VERSION")}
            }),
        )?)
        .await?;
    let hello = result_as::<HelloResult>(provider.response("hello").await?)?;
    if hello.protocol != "utterpipe.tts"
        || hello.version != 1
        || hello.provider.slug != cli.expected_provider
        || !hello.capabilities.synthesis
        || !hello.delivery_modes.contains(&DeliveryMode::Complete)
        || !hello
            .audio_formats
            .iter()
            .any(|format| format == "audio/wav;codec=pcm_s16le")
    {
        return Err("provider hello violates mandatory v1 capabilities".into());
    }
    semver::Version::parse(&hello.provider.version)
        .map_err(|_| "provider product version is not SemVer 2.0")?;
    if delivery == DeliveryMode::Incremental
        && (!hello.delivery_modes.contains(&DeliveryMode::Incremental)
            || !hello.audio_formats.iter().any(|format| {
                matches!(
                    format.as_str(),
                    "audio/pcm;codec=pcm_s16le"
                        | "audio/mpeg"
                        | "audio/ogg;codecs=opus"
                        | "audio/aac"
                        | "audio/flac"
                )
            }))
    {
        return Err("provider does not advertise incremental delivery".into());
    }

    let (modes, formats): (Value, Vec<&str>) = match delivery {
        DeliveryMode::Complete => (
            json!(["complete"]),
            vec![
                "audio/flac",
                "audio/aac",
                "audio/ogg;codecs=opus",
                "audio/mpeg",
                "audio/wav;codec=pcm_s16le",
            ],
        ),
        DeliveryMode::Incremental => (
            json!(["incremental"]),
            vec![
                "audio/flac",
                "audio/aac",
                "audio/ogg;codecs=opus",
                "audio/mpeg",
                "audio/pcm;codec=pcm_s16le",
            ],
        ),
    };
    provider
        .send(&Request::new(
            "init",
            "session.initialize",
            json!({
                "data_dir":data_dir,"cache_dir":cache_dir,"options":options,
                "selection":{"model_id":cli.model_id,"voice_id":cli.voice_id},
                "limits":{"max_text_code_points":500,"max_audio_bytes":1048576,"synthesis_timeout_ms":timeout.as_millis() as u64},
                "accepted_delivery_modes":modes,"accepted_audio_formats":formats
            }),
        )?)
        .await?;
    let initialized = result_as::<InitializeResult>(provider.response("init").await?)?;
    if !initialized.ready
        || initialized.delivery_mode != delivery
        || !formats.contains(&initialized.audio_format.as_str())
        || !hello.audio_formats.contains(&initialized.audio_format)
        || initialized.options_schema_version == 0
    {
        return Err("provider returned an invalid initialization result".into());
    }

    provider
        .send(&Request::new(
            "synth",
            "synthesis.start",
            json!({"text":"UtterPipe conformance."}),
        )?)
        .await?;
    let mut tracker =
        SynthesisTracker::new_for_format("synth", 1_048_576, initialized.audio_format);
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
