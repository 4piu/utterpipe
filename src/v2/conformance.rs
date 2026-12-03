//! Conformance checks for a v2 provider (SPEC-V2), over any byte stream.
//!
//! The host side here is strict: every stream rule is checked through
//! [`Inbound`], and every terminal response must come after its streams end.
//! A check that the provider's timing makes impossible (for example `busy`
//! when every output fits the window) is reported as skipped, not passed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::audio::RegisteredAudioFormat;
use crate::framing as utp1;
use crate::json::parse_object;
use crate::message::{
    AudioDelivery, Capability, DeliveryMode, ErrorCode, Event, Request, Response, valid_slug,
};
use crate::schema::verify_utterance_schema_digest;
use crate::{PROTOCOL_ID, UTTERANCE_SCHEMA_PROFILE};

use super::framing::{self as utp2, Frame, FrameKind};
use super::message::{
    EVENT_STREAM_CREDIT, EVENT_STREAM_OPEN, FRAMING, HelloResultV2, MAX_CREDIT_GRANT,
    MIN_STREAM_WINDOW, PROTOCOL_MAJOR, RuntimeInitializeResultV2, SLOT_SYNTHESIS, StreamOpenParams,
    SynthesisResultV2,
};
use super::stream::{Delivery, Inbound, Side};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

pub const SHORT_TEXT: &str = "UtterPipe conformance.";
/// Long enough that most engines produce more than one 64 KiB window.
pub const LONG_TEXT: &str = "UtterPipe conformance checks that a provider keeps several \
    syntheses apart, waits for credit before it sends more audio, answers busy when every \
    slot is taken, and cancels one request without disturbing the others. This sentence is \
    long on purpose, so that its audio is larger than the smallest stream window.";

#[derive(Clone, Debug)]
pub struct Config {
    pub expected_provider: String,
    pub provider_options: Value,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub delivery: DeliveryMode,
    pub timeout: Duration,
    /// Synthesis slots to request; `None` asks for the advertised maximum.
    pub slots: Option<u32>,
    pub text: String,
    pub long_text: String,
}

/// One line of the report: `PASS …` or `SKIP …`.
pub type Report = Vec<String>;

/// Runs every check in one runtime session, ending with shutdown. The
/// caller checks that the provider process exits afterwards.
pub async fn run<R, W>(mut reader: R, mut writer: W, config: &Config) -> Result<Report>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let hello = hello(&mut reader, &mut writer, config).await?;
    // UTP2 from here. A reader task keeps timeouts from cutting a frame.
    let (sender, frames) = mpsc::channel(64);
    let reader_task = tokio::spawn(async move {
        loop {
            let frame = utp2::read_frame(&mut reader).await.transpose();
            let done = !matches!(frame, Some(Ok(_)));
            if let Some(frame) = frame
                && sender.send(frame).await.is_err()
            {
                break;
            }
            if done {
                break;
            }
        }
    });
    let mut host = Host {
        frames,
        writer,
        timeout: config.timeout,
        inbound: Inbound::new(Side::Provider, MIN_STREAM_WINDOW),
        delivery: None,
        next_id: 0,
    };
    let result = checks(&mut host, config, &hello).await;
    reader_task.abort();
    result
}

async fn checks<W: AsyncWrite + Unpin>(
    host: &mut Host<W>,
    config: &Config,
    hello: &HelloResultV2,
) -> Result<Report> {
    let mut report = Report::new();
    report.push(format!(
        "PASS hello selects v2 (max synthesis slots {})",
        hello.max_slots[SLOT_SYNTHESIS]
    ));
    let slots = host.initialize(config, hello).await?;
    report.push(format!("PASS initialize grants {slots} synthesis slot(s)"));

    let overlap = host.concurrent(slots, &config.text).await?;
    report.push(format!(
        "PASS {slots} concurrent synthesis(es) with credit; at most {overlap} stream(s) open at once"
    ));
    host.busy_and_cancel(slots, &config.long_text, &mut report)
        .await?;
    host.shutdown_with_active(&config.text).await?;
    report.push("PASS shutdown ends the active synthesis first".into());
    Ok(report)
}

/// What the host saw, already checked.
#[derive(Debug)]
enum Seen {
    Response(Response),
    Open(StreamOpenParams),
    Data { stream: u32, bytes: u32 },
    Ended,
    Aborted { stream: u32 },
    OtherEvent,
}

struct Host<W> {
    frames: mpsc::Receiver<std::result::Result<Frame, utp2::FrameError>>,
    writer: W,
    timeout: Duration,
    inbound: Inbound,
    delivery: Option<AudioDelivery>,
    next_id: u32,
}

/// The opening exchange, in UTP1 (SPEC-V2 §4.1).
async fn hello<R, W>(reader: &mut R, writer: &mut W, config: &Config) -> Result<HelloResultV2>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    {
        let request = Request::new(
            "hello",
            "protocol.hello",
            json!({
                "protocol":PROTOCOL_ID,"versions":[PROTOCOL_MAJOR],
                "expected_provider":config.expected_provider,"session":"runtime",
                "utterance_schema_profiles":[UTTERANCE_SCHEMA_PROFILE],
                "host":{"name":"utterpipe-conformance","version":env!("CARGO_PKG_VERSION")}
            }),
        )?;
        let limits = utp1::Limits::default();
        tokio::time::timeout(
            config.timeout,
            utp1::write_frame(writer, &request.to_frame()?, limits),
        )
        .await??;
        let frame = tokio::time::timeout(config.timeout, utp1::read_frame(reader, limits))
            .await??
            .ok_or("provider exited before answering hello")?;
        if frame.kind != utp1::FrameKind::Control {
            return Err("hello must be answered in a UTP1 control frame".into());
        }
        let hello: HelloResultV2 = result_as(Response::parse(&frame.payload)?, "hello")?;
        let base = &hello.base;
        if base.protocol != PROTOCOL_ID
            || base.version != PROTOCOL_MAJOR
            || base.framing != FRAMING
            || base.provider.slug != config.expected_provider
            || !valid_slug(&base.provider.slug)
            || base.utterance_schema_profile != UTTERANCE_SCHEMA_PROFILE
            || !base
                .capabilities
                .iter()
                .any(|item| item == Capability::SYNTHESIS)
        {
            return Err("hello violates the mandatory v2 identity or capabilities".into());
        }
        semver::Version::parse(&base.provider.version)
            .map_err(|_| "provider product version is not SemVer 2.0")?;
        if !hello.extensions.is_empty() {
            return Err("provider selected an extension the host did not offer".into());
        }
        if !hello.required_extensions.is_empty() {
            return Err(format!(
                "provider requires extensions {:?}; core conformance cannot continue",
                hello.required_extensions
            )
            .into());
        }
        if !base
            .audio_deliveries
            .iter()
            .any(|item| item.mode == DeliveryMode::Complete)
            || base.audio_deliveries.iter().any(|delivery| {
                RegisteredAudioFormat::parse(&delivery.format).is_none_or(|format| {
                    match delivery.mode {
                        DeliveryMode::Complete => !format.supports_complete(),
                        DeliveryMode::Incremental => !format.supports_incremental(),
                    }
                })
            })
        {
            return Err("hello contains invalid audio delivery pairs".into());
        }
        if !hello
            .max_slots
            .get(SLOT_SYNTHESIS)
            .is_some_and(|slots| *slots >= 1)
        {
            return Err("hello must advertise at least one synthesis slot".into());
        }
        Ok(hello)
    }
}

impl<W: AsyncWrite + Unpin> Host<W> {
    async fn initialize(&mut self, config: &Config, hello: &HelloResultV2) -> Result<u32> {
        let offers: Vec<AudioDelivery> = hello
            .base
            .audio_deliveries
            .iter()
            .filter(|delivery| delivery.mode == config.delivery)
            .cloned()
            .collect();
        if offers.is_empty() {
            return Err(format!("provider advertises no {:?} delivery", config.delivery).into());
        }
        let requested = config
            .slots
            .unwrap_or(hello.max_slots[SLOT_SYNTHESIS])
            .max(1);
        let id = self
            .request(
                "session.initialize",
                json!({
                    "data_dir":config.data_dir,"cache_dir":config.cache_dir,
                    "provider_options":config.provider_options,
                    "limits":{"max_text_code_points":500,"max_audio_bytes":16_777_216,
                              "synthesis_timeout_ms":config.timeout.as_millis() as u64},
                    "accepted_audio_deliveries":offers,
                    "slots":{SLOT_SYNTHESIS:requested},
                    "initial_stream_window_bytes":MIN_STREAM_WINDOW
                }),
            )
            .await?;
        let response = self.response(&id).await?;
        let initialized: RuntimeInitializeResultV2 = result_as(response, "initialize")?;
        let base = &initialized.base;
        if !base.ready
            || base.audio_deliveries.is_empty()
            || base
                .audio_deliveries
                .iter()
                .any(|item| !offers.contains(item))
        {
            return Err("provider returned an invalid initialization result".into());
        }
        verify_utterance_schema_digest(
            &base.utterance_options_schema,
            &base.utterance_options_schema_digest,
        )?;
        let granted = initialized.slots.get(SLOT_SYNTHESIS).copied().unwrap_or(0);
        if initialized.slots.len() != 1 || !(1..=requested).contains(&granted) {
            return Err(format!(
                "slot grant {:?} must be synthesis between 1 and the requested {requested}",
                initialized.slots
            )
            .into());
        }
        self.delivery = Some(base.audio_deliveries[0].clone());
        Ok(granted)
    }

    async fn send(&mut self, payload: Vec<u8>) -> Result<()> {
        tokio::time::timeout(
            self.timeout,
            utp2::write_frame(&mut self.writer, &Frame::control(payload)),
        )
        .await??;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<String> {
        self.next_id += 1;
        let id = format!("c{}", self.next_id);
        let request = Request::new(&id, method, params)?;
        self.send(request.to_frame()?.payload).await?;
        Ok(id)
    }

    async fn synthesize(&mut self, text: &str) -> Result<String> {
        let delivery = self.delivery.clone().expect("initialized");
        self.request(
            "synthesis.start",
            json!({"text":text,"audio_delivery":delivery,"utterance_options":{}}),
        )
        .await
    }

    async fn credit(&mut self, stream: u32, bytes: u32) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        if let Some(params) = self.inbound.grant(stream, bytes)? {
            let event = Event::new(EVENT_STREAM_CREDIT, params)?;
            self.send(event.to_frame()?.payload).await?;
        }
        Ok(())
    }

    async fn next(&mut self) -> Result<Seen> {
        let timeout = self.timeout;
        self.next_within(timeout)
            .await?
            .ok_or_else(|| "provider sent nothing before the timeout".into())
    }

    /// The next frame, or `None` when the provider stays quiet for `wait`.
    async fn next_within(&mut self, wait: Duration) -> Result<Option<Seen>> {
        let Ok(frame) = tokio::time::timeout(wait, self.frames.recv()).await else {
            return Ok(None);
        };
        let frame = frame.ok_or("provider exited during the session")??;
        self.check(frame).map(Some)
    }

    fn check(&mut self, frame: Frame) -> Result<Seen> {
        if frame.kind == FrameKind::Data {
            return Ok(match self.inbound.accept(frame)? {
                Delivery::Data { stream, bytes } => Seen::Data {
                    stream,
                    bytes: bytes.len() as u32,
                },
                Delivery::Ended { .. } => Seen::Ended,
                Delivery::Aborted { stream } => Seen::Aborted { stream },
            });
        }
        let payload = &frame.payload;
        match parse_object(payload)?.get("kind").and_then(Value::as_str) {
            Some("response") => {
                let response = Response::parse(payload)?;
                self.inbound.request_ended(&response.id)?;
                Ok(Seen::Response(response))
            }
            Some("event") => {
                let event = Event::parse(payload)?;
                if event.event != EVENT_STREAM_OPEN {
                    return Ok(Seen::OtherEvent);
                }
                let params: StreamOpenParams = serde_json::from_value(Value::Object(event.params))?;
                params
                    .content
                    .check_audio(self.delivery.as_ref().expect("initialized"))?;
                self.inbound.open(&params)?;
                Ok(Seen::Open(params))
            }
            _ => Err("the core defines no provider requests".into()),
        }
    }

    async fn response(&mut self, id: &str) -> Result<Response> {
        match self.next().await? {
            Seen::Response(response) if response.id == id => Ok(response),
            other => Err(format!("expected the response to {id}, got {other:?}").into()),
        }
    }

    /// `slots` syntheses at once, credit topped up as audio arrives. Returns
    /// the most streams that were open at the same time.
    async fn concurrent(&mut self, slots: u32, text: &str) -> Result<usize> {
        let mut pending = BTreeSet::new();
        for _ in 0..slots {
            pending.insert(self.synthesize(text).await?);
        }
        let mut streams = BTreeMap::new();
        let mut open = 0_usize;
        let mut most_open = 0;
        while !pending.is_empty() {
            match self.next().await? {
                Seen::Open(params) => {
                    if !pending.contains(&params.request_id)
                        || streams
                            .insert(params.request_id.clone(), params.stream)
                            .is_some()
                    {
                        return Err(format!(
                            "unexpected stream.open for request {}",
                            params.request_id
                        )
                        .into());
                    }
                    open += 1;
                    most_open = most_open.max(open);
                }
                Seen::Data { stream, bytes } => self.credit(stream, bytes).await?,
                Seen::Ended => open -= 1,
                Seen::Aborted { stream } => {
                    return Err(format!("stream {stream} aborted in a successful run").into());
                }
                Seen::Response(response) => {
                    let id = response.id.clone();
                    if !pending.remove(&id) {
                        return Err(format!("unexpected response {id}").into());
                    }
                    let result: SynthesisResultV2 = result_as(response, "synthesis")?;
                    if streams.get(&id) != Some(&result.audio.stream) {
                        return Err(format!(
                            "{id} names stream {}, not the one it opened",
                            result.audio.stream
                        )
                        .into());
                    }
                }
                Seen::OtherEvent => {}
            }
        }
        Ok(most_open)
    }

    /// Fills every slot without giving credit, then checks `busy` and the
    /// cancel order (SPEC-V2 §9, §11).
    async fn busy_and_cancel(&mut self, slots: u32, text: &str, report: &mut Report) -> Result<()> {
        let mut active = BTreeSet::new();
        for _ in 0..slots {
            active.insert(self.synthesize(text).await?);
        }
        let extra = self.synthesize(text).await?;
        let mut streams = BTreeMap::new();
        // Until the extra request is answered or opens a stream.
        loop {
            match self.next().await? {
                Seen::Open(params) => {
                    if params.request_id == extra {
                        if active.len() as u32 == slots {
                            return Err("provider ran more syntheses than its granted slots".into());
                        }
                        streams.insert(params.request_id, params.stream);
                        active.insert(extra.clone());
                        report.push(
                            "SKIP busy (a synthesis finished within its first window)".into(),
                        );
                        break;
                    }
                    streams.insert(params.request_id, params.stream);
                }
                Seen::Response(response) if response.id == extra => {
                    if let Err(error) = &response.outcome
                        && error.code.0 == ErrorCode::BUSY
                    {
                        report.push("PASS busy beyond the granted slots".into());
                        break;
                    }
                    if active.len() as u32 == slots {
                        return Err(format!(
                            "request beyond the granted slots got {:?}, not busy",
                            response.outcome
                        )
                        .into());
                    }
                    let _: SynthesisResultV2 = result_as(response, "synthesis")?;
                    report.push("SKIP busy (a synthesis finished within its first window)".into());
                    break;
                }
                Seen::Response(response) => {
                    if !active.remove(&response.id) {
                        return Err(format!("unexpected response {}", response.id).into());
                    }
                    let _: SynthesisResultV2 = result_as(response, "synthesis")?;
                }
                _ => {}
            }
        }

        // Let every running synthesis stall on its window: all streams open,
        // then nothing for a quiet spell. Without credit, any overrun fails.
        let quiet =
            (self.timeout / 10).clamp(Duration::from_millis(100), Duration::from_millis(500));
        loop {
            let seen = match self.next_within(quiet).await? {
                Some(seen) => seen,
                None if active.iter().all(|id| streams.contains_key(id)) => break,
                None => self.next().await?,
            };
            match seen {
                Seen::Open(params) => {
                    streams.insert(params.request_id, params.stream);
                }
                Seen::Response(response) => {
                    if !active.remove(&response.id) {
                        return Err(format!("unexpected response {}", response.id).into());
                    }
                    let _: SynthesisResultV2 = result_as(response, "synthesis")?;
                }
                Seen::Aborted { stream } => {
                    return Err(format!("stream {stream} aborted in a successful run").into());
                }
                _ => {}
            }
        }

        // Cancel one stalled synthesis; credit flows only after the answer.
        let Some(target) = active.first().cloned() else {
            report.push("SKIP cancel (every synthesis finished within its first window)".into());
            return Ok(());
        };
        let cancel = self
            .request("synthesis.cancel", json!({"request_id":target}))
            .await?;
        let mut aborted = BTreeSet::new();
        let mut accepted = None;
        let mut target_done = false;
        while !active.is_empty() || accepted.is_none() {
            match self.next().await? {
                Seen::Open(params) => {
                    streams.insert(params.request_id, params.stream);
                    if accepted.is_some() {
                        self.credit(params.stream, MAX_CREDIT_GRANT).await?;
                    }
                }
                Seen::Data { stream, bytes } if accepted.is_some() => {
                    self.credit(stream, bytes).await?;
                }
                Seen::Aborted { stream } => {
                    aborted.insert(stream);
                }
                Seen::Response(response) if response.id == cancel => {
                    let result: Value = result_as(response, "synthesis.cancel")?;
                    let was_accepted = result["accepted"]
                        .as_bool()
                        .ok_or("cancel result needs accepted")?;
                    if was_accepted == target_done {
                        return Err(if was_accepted {
                            "cancel was accepted for a synthesis that had already ended".into()
                        } else {
                            "cancel refused a synthesis that was still running".into()
                        });
                    }
                    if was_accepted
                        && let Some(stream) = streams.get(&target)
                        && !aborted.contains(stream)
                    {
                        return Err("ABORT must precede an accepted cancel's response".into());
                    }
                    accepted = Some(was_accepted);
                    let open: Vec<u32> = streams.values().copied().collect();
                    for stream in open {
                        self.credit(stream, MAX_CREDIT_GRANT).await?;
                    }
                }
                Seen::Response(response) => {
                    let id = response.id.clone();
                    if !active.remove(&id) {
                        return Err(format!("unexpected response {id}").into());
                    }
                    if id == target && accepted == Some(true) {
                        match &response.outcome {
                            Err(error) if error.code.0 == ErrorCode::CANCELLED => {}
                            other => {
                                return Err(
                                    format!("a cancelled synthesis ended with {other:?}").into()
                                );
                            }
                        }
                    } else {
                        // Includes the target finishing before the provider
                        // saw the cancel.
                        target_done |= id == target;
                        let _: SynthesisResultV2 = result_as(response, "synthesis")?;
                    }
                }
                _ => {}
            }
        }
        report.push(if accepted == Some(true) {
            "PASS cancel: ABORT, then the cancel response, then cancelled".into()
        } else {
            "SKIP cancel (the synthesis finished before the cancel)".into()
        });
        Ok(())
    }

    async fn shutdown_with_active(&mut self, text: &str) -> Result<()> {
        let id = self.synthesize(text).await?;
        let shutdown = self.request("session.shutdown", json!({})).await?;
        let mut ended = false;
        loop {
            match self.next().await? {
                Seen::Open(params) => self.credit(params.stream, MAX_CREDIT_GRANT).await?,
                Seen::Data { stream, bytes } => self.credit(stream, bytes).await?,
                Seen::Response(response) if response.id == id => {
                    ended = true;
                    if let Err(error) = &response.outcome
                        && error.code.0 != ErrorCode::CANCELLED
                    {
                        return Err(format!("synthesis at shutdown ended with {error:?}").into());
                    }
                }
                Seen::Response(response) if response.id == shutdown => {
                    if !ended {
                        return Err("shutdown answered before its active synthesis ended".into());
                    }
                    let result: Value = result_as(response, "session.shutdown")?;
                    if result != json!({"accepted":true}) {
                        return Err("shutdown must answer accepted=true".into());
                    }
                    break;
                }
                Seen::Response(response) => {
                    return Err(format!("unexpected response {}", response.id).into());
                }
                _ => {}
            }
        }
        match tokio::time::timeout(self.timeout, self.frames.recv()).await {
            Ok(None) => Ok(()),
            Ok(Some(Ok(_))) => Err("provider sent a frame after shutdown".into()),
            Ok(Some(Err(error))) => Err(error.into()),
            Err(_) => Err("provider kept its output open after shutdown".into()),
        }
    }
}

fn result_as<T: serde::de::DeserializeOwned>(response: Response, what: &str) -> Result<T> {
    let result = response
        .outcome
        .map_err(|error| format!("{what} returned {}: {}", error.code, error.message))?;
    serde_json::from_value(result).map_err(|error| format!("{what} result: {error}").into())
}
