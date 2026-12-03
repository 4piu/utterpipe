//! Deterministic v2 provider for conformance tests (SPEC-V2).
//!
//! It speaks only major 2: the opening hello in UTP1, then UTP2. Syntheses
//! run concurrently up to the granted `synthesis` slots, each on its own
//! audio stream, and wait for credit before sending audio. The main loop is
//! the only writer, which keeps the ordering rules: `stream.open` before
//! data, `END`/`ABORT` before the terminal response, and on cancel `ABORT`,
//! the cancel response, then `cancelled`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinHandle;

use crate::audio::{PcmFormat, pcm16_wave};
use crate::fake::{
    FakeOptions, SLUG, VERSION, catalog_item, deterministic_pcm, has_duplicate_deliveries,
    is_management_method, is_runtime_method, parse_options, provider_options_schema, require_empty,
    supported_audio_deliveries, utterance_options_schema, valid_scope, validate_roots,
    wait_or_cancel,
};
use crate::framing as utp1;
use crate::json::parse_object;
use crate::message::{
    AudioDelivery, Capability, CatalogDescriptor, CatalogItemsParams, DeliveryMode, ErrorCode,
    Event, HelloResult, MessageError, ProtocolError, ProviderIdentity, Request, Response,
    RuntimeInitializeResult, SessionMode, SynthesisCancelParams, SynthesisStartParams,
};
use crate::schema::{utterance_schema_digest, validate_utterance_options};
use crate::{PROTOCOL_ID, UTTERANCE_SCHEMA_PROFILE};

use super::framing::{self as utp2, Frame, FrameKind};
use super::message::{
    EVENT_STREAM_CREDIT, EVENT_STREAM_OPEN, Extension, FRAMING, HelloParamsV2, HelloResultV2,
    MAX_STREAM_WINDOW, MIN_STREAM_WINDOW, ManagementInitializeParamsV2,
    ManagementInitializeResultV2, PROTOCOL_MAJOR, RuntimeInitializeParamsV2,
    RuntimeInitializeResultV2, SLOT_MANAGEMENT, SLOT_SYNTHESIS, Slots, StreamContent,
    StreamCreditParams, SynthesisAudio, SynthesisResultV2, grant_session_slots,
    negotiate_extensions,
};
use super::stream::{Outbound, Side, StreamError};

/// Most syntheses the fake runs at once; the provider option `max_slots`
/// lowers it.
pub const MAX_SYNTHESIS_SLOTS: u32 = 4;
pub const MAX_MANAGEMENT_SLOTS: u32 = 2;
/// A private extension the fake accepts, to exercise negotiation.
pub const ECHO_EXTENSION: &str = "x-utterpipe.echo";
/// The fake sends audio in pieces of at most this size, so a host that tops
/// credit up at half the (at least 64 KiB) window never stalls it.
const PIECE_BYTES: usize = 16_384;

#[derive(Debug, thiserror::Error)]
pub enum FakeV2Error {
    #[error(transparent)]
    Opening(#[from] utp1::FrameError),
    #[error(transparent)]
    Frame(#[from] utp2::FrameError),
    #[error(transparent)]
    Message(#[from] MessageError),
    #[error(transparent)]
    Stream(#[from] StreamError),
    #[error("protocol violation: {0}")]
    Violation(&'static str),
}

struct Runtime {
    deliveries: Vec<AudioDelivery>,
    options: FakeOptions,
    max_text_code_points: u64,
    max_audio_bytes: u32,
}

struct Active {
    class: &'static str,
    stream: Option<u32>,
    cancelled: bool,
    cancel: watch::Sender<bool>,
    credit: Arc<Semaphore>,
    task: JoinHandle<()>,
}

enum Output {
    Open { id: String, content: StreamContent },
    Data { id: String, bytes: Vec<u8> },
    Done { id: String, outcome: Outcome },
}

enum Outcome {
    Audio,
    Result(Value),
    Failed(ProtocolError),
}

struct Session {
    mode: SessionMode,
    initialized: bool,
    runtime: Option<Runtime>,
    management_delay_ms: u64,
    slots: Slots,
    window: u32,
    outbound: Outbound,
    active: HashMap<String, Active>,
}

/// Runs the v2 fake provider over arbitrary byte streams.
pub async fn run<R, W>(mut reader: R, mut writer: W) -> Result<(), FakeV2Error>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let Some(mode) = opening(&mut reader, &mut writer).await? else {
        return Ok(());
    };
    let (input_tx, mut input_rx) = mpsc::channel(8);
    let reader_task = tokio::spawn(read_frames(reader, input_tx));
    let (output_tx, mut output_rx) = mpsc::channel::<Output>(16);
    let mut session = Session {
        mode,
        initialized: false,
        runtime: None,
        management_delay_ms: 0,
        slots: Slots::new(),
        window: 0,
        outbound: Outbound::new(Side::Provider, 0),
        active: HashMap::new(),
    };

    let result = loop {
        tokio::select! {
            output = output_rx.recv(), if !session.active.is_empty() => {
                if let Some(output) = output
                    && let Err(error) = deliver(&mut session, output, &mut writer).await
                {
                    break Err(error);
                }
            }
            input = input_rx.recv() => {
                let Some(input) = input else { break Ok(()) };
                let frame = match input {
                    Ok(frame) => frame,
                    Err(error) => break Err(error.into()),
                };
                match handle_frame(&mut session, frame, &output_tx, &mut writer).await {
                    Ok(true) => break Ok(()),
                    Ok(false) => {}
                    Err(error) => break Err(error),
                }
            }
        }
    };
    for (_, active) in session.active.drain() {
        let _ = active.cancel.send(true);
        active.task.abort();
    }
    reader_task.abort();
    result
}

/// The opening exchange, in UTP1 framing (SPEC-V2 §4.1). Returns the
/// session mode once major 2 is selected.
async fn opening<R, W>(reader: &mut R, writer: &mut W) -> Result<Option<SessionMode>, FakeV2Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        let Some(frame) = utp1::read_frame(reader, utp1::Limits::default()).await? else {
            return Ok(None);
        };
        if frame.kind != utp1::FrameKind::Control {
            return Err(FakeV2Error::Violation("audio before hello"));
        }
        let request = Request::parse(&frame.payload)
            .map_err(|_| FakeV2Error::Violation("malformed hello"))?;
        let (response, mode) = hello(request);
        utp1::write_frame(writer, &response.to_frame()?, utp1::Limits::default()).await?;
        if mode.is_some() {
            return Ok(mode);
        }
    }
}

fn hello(request: Request) -> (Response, Option<SessionMode>) {
    let fail = |code: &str, message: &str| ProtocolError::new(code, message);
    if request.method != "protocol.hello" {
        let error = fail(
            ErrorCode::INVALID_STATE,
            "first request must be protocol.hello",
        );
        return (Response::error(request.id, error), None);
    }
    let params: HelloParamsV2 = match request.params_as() {
        Ok(params) => params,
        Err(error) => return (Response::error(request.id, error), None),
    };
    let base = &params.base;
    let error = if base.protocol != PROTOCOL_ID || !base.versions.contains(&PROTOCOL_MAJOR) {
        Some(fail(
            ErrorCode::UNSUPPORTED_PROTOCOL,
            "protocol major 2 was not offered",
        ))
    } else if base.expected_provider != SLUG {
        Some(fail(
            ErrorCode::PROVIDER_MISMATCH,
            "expected provider does not match",
        ))
    } else if !base
        .utterance_schema_profiles
        .iter()
        .any(|profile| profile == UTTERANCE_SCHEMA_PROFILE)
    {
        Some(fail(
            ErrorCode::UNSUPPORTED_SCHEMA_PROFILE,
            "utterance schema profile 1 was not offered",
        ))
    } else {
        None
    };
    if let Some(error) = error {
        return (Response::error(request.id, error), None);
    }
    let supported = [Extension {
        name: ECHO_EXTENSION.into(),
        version: 1,
    }];
    let extensions = match negotiate_extensions(&params.extensions, &supported, &[]) {
        Ok(extensions) => extensions,
        Err(error) => return (Response::error(request.id, error), None),
    };
    let result = HelloResultV2 {
        base: HelloResult {
            protocol: PROTOCOL_ID.into(),
            version: PROTOCOL_MAJOR,
            framing: FRAMING.into(),
            provider: ProviderIdentity {
                slug: SLUG.into(),
                name: "UtterPipe deterministic fake (v2)".into(),
                vendor: "UtterPipe contributors".into(),
                version: VERSION.into(),
            },
            capabilities: vec![
                Capability::SYNTHESIS.into(),
                Capability::SYNTHESIS_CANCEL.into(),
                Capability::CATALOG.into(),
            ],
            audio_deliveries: supported_audio_deliveries(),
            utterance_schema_profile: UTTERANCE_SCHEMA_PROFILE.into(),
            provider_options_schema: options_schema(),
            management_options_schema: options_schema(),
            catalogs: vec![CatalogDescriptor {
                id: "voices".into(),
                name: "Voices".into(),
                description: "Deterministic fake voice renderings.".into(),
                item_kind: "voice".into(),
                patchable_provider_options: vec![],
                patchable_utterance_options: vec!["tone".into()],
            }],
            import_kinds: vec![],
        },
        extensions,
        required_extensions: vec![],
        max_slots: Slots::from([
            (SLOT_SYNTHESIS.to_owned(), MAX_SYNTHESIS_SLOTS),
            (SLOT_MANAGEMENT.to_owned(), MAX_MANAGEMENT_SLOTS),
        ]),
    };
    match Response::success(&request.id, result) {
        Ok(response) => (response, Some(params.base.session)),
        Err(_) => (
            Response::error(request.id, fail(ErrorCode::INTERNAL, "hello result failed")),
            None,
        ),
    }
}

/// v1's fake options plus `max_slots`, the user's cap on synthesis slots.
fn options_schema() -> Value {
    let mut schema = provider_options_schema();
    schema["properties"]["max_slots"] = json!({
        "type":"integer","minimum":1,"maximum":MAX_SYNTHESIS_SLOTS,"default":MAX_SYNTHESIS_SLOTS
    });
    schema
}

fn split_options(mut options: Map<String, Value>) -> Result<(FakeOptions, u32), ProtocolError> {
    let max_slots = match options.remove("max_slots") {
        None => MAX_SYNTHESIS_SLOTS,
        Some(value) => value
            .as_u64()
            .filter(|slots| (1..=u64::from(MAX_SYNTHESIS_SLOTS)).contains(slots))
            .map(|slots| slots as u32)
            .ok_or_else(|| {
                ProtocolError::new(ErrorCode::INVALID_PROVIDER_OPTIONS, "max_slots is invalid")
            })?,
    };
    Ok((parse_options(options)?, max_slots))
}

async fn read_frames<R: AsyncRead + Unpin>(
    mut reader: R,
    sender: mpsc::Sender<Result<Frame, utp2::FrameError>>,
) {
    loop {
        match utp2::read_frame(&mut reader).await {
            Ok(Some(frame)) => {
                if sender.send(Ok(frame)).await.is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                let _ = sender.send(Err(error)).await;
                break;
            }
        }
    }
}

async fn send<W: AsyncWrite + Unpin>(writer: &mut W, frame: Frame) -> Result<(), FakeV2Error> {
    Ok(utp2::write_frame(writer, &frame).await?)
}

async fn respond<W: AsyncWrite + Unpin>(
    writer: &mut W,
    response: Response,
) -> Result<(), FakeV2Error> {
    send(writer, Frame::control(response.to_frame()?.payload)).await
}

async fn reply<W: AsyncWrite + Unpin>(
    writer: &mut W,
    id: &str,
    outcome: Result<Value, ProtocolError>,
) -> Result<(), FakeV2Error> {
    let response = match outcome {
        Ok(result) => Response::success(id, result)?,
        Err(error) => Response::error(id, error),
    };
    respond(writer, response).await
}

async fn emit<W: AsyncWrite + Unpin>(writer: &mut W, event: Event) -> Result<(), FakeV2Error> {
    send(writer, Frame::control(event.to_frame()?.payload)).await
}

fn cancelled_error() -> ProtocolError {
    ProtocolError::new(ErrorCode::CANCELLED, "operation was cancelled")
}

/// Output from an operation task. Anything from a cancelled operation except
/// its end is dropped: its stream was already aborted.
async fn deliver<W: AsyncWrite + Unpin>(
    session: &mut Session,
    output: Output,
    writer: &mut W,
) -> Result<(), FakeV2Error> {
    match output {
        Output::Open { id, content } => {
            let Some(active) = session
                .active
                .get_mut(&id)
                .filter(|active| !active.cancelled)
            else {
                return Ok(());
            };
            let params = session.outbound.open(&id, content)?;
            active.stream = Some(params.stream);
            emit(writer, Event::new(EVENT_STREAM_OPEN, &params)?).await?;
            active.credit.add_permits(session.window as usize);
        }
        Output::Data { id, bytes } => {
            let Some(stream) = session
                .active
                .get(&id)
                .filter(|active| !active.cancelled)
                .and_then(|active| active.stream)
            else {
                return Ok(());
            };
            session.outbound.spend(stream, bytes.len() as u64)?;
            send(writer, Frame::data(stream, bytes)).await?;
        }
        Output::Done { id, outcome } => {
            let Some(active) = session.active.remove(&id) else {
                return Ok(());
            };
            if active.cancelled {
                return reply(writer, &id, Err(cancelled_error())).await;
            }
            let stream = active.stream;
            match (outcome, stream) {
                (Outcome::Audio, Some(stream)) => {
                    send(writer, Frame::end(stream, Vec::new())).await?;
                    session.outbound.close(stream);
                    let result = SynthesisResultV2 {
                        audio: SynthesisAudio { stream },
                    };
                    reply(
                        writer,
                        &id,
                        Ok(serde_json::to_value(result).map_err(MessageError::Encode)?),
                    )
                    .await?;
                }
                (Outcome::Audio, None) => {
                    return Err(FakeV2Error::Violation("synthesis ended without a stream"));
                }
                (Outcome::Result(value), _) => reply(writer, &id, Ok(value)).await?,
                (Outcome::Failed(error), stream) => {
                    if let Some(stream) = stream {
                        send(writer, Frame::abort(stream)).await?;
                        session.outbound.close(stream);
                    }
                    reply(writer, &id, Err(error)).await?;
                }
            }
        }
    }
    Ok(())
}

/// One frame from the host. `Ok(true)` ends the session.
async fn handle_frame<W: AsyncWrite + Unpin>(
    session: &mut Session,
    frame: Frame,
    output_tx: &mpsc::Sender<Output>,
    writer: &mut W,
) -> Result<bool, FakeV2Error> {
    if frame.kind == FrameKind::Data {
        // The core has no host-to-provider streams (SPEC-V2 §5.1).
        return Err(FakeV2Error::Violation(
            "host data stream without an extension",
        ));
    }
    let object = parse_object(&frame.payload).map_err(|_| FakeV2Error::Violation("bad JSON"))?;
    match object.get("kind").and_then(Value::as_str) {
        Some("event") => {
            let event = Event::parse(&frame.payload)?;
            if event.event == EVENT_STREAM_CREDIT {
                let params: StreamCreditParams =
                    serde_json::from_value(Value::Object(event.params))
                        .map_err(|_| FakeV2Error::Violation("malformed stream.credit"))?;
                session.outbound.credited(&params)?;
                if let Some(active) = session
                    .active
                    .values()
                    .find(|active| active.stream == Some(params.stream))
                {
                    active.credit.add_permits(params.bytes as usize);
                }
            }
            // Other events are ignored (v1 §6).
            Ok(false)
        }
        Some("request") => {
            let request = Request::parse(&frame.payload)?;
            if session.active.contains_key(&request.id) {
                // A reused outstanding ID is fatal (v1 §6).
                return Err(FakeV2Error::Violation("duplicate outstanding request ID"));
            }
            handle_request(session, request, output_tx, writer).await
        }
        // The core defines no provider-sent requests, so no host responses.
        _ => Err(FakeV2Error::Violation("unexpected control message")),
    }
}

async fn handle_request<W: AsyncWrite + Unpin>(
    session: &mut Session,
    request: Request,
    output_tx: &mpsc::Sender<Output>,
    writer: &mut W,
) -> Result<bool, FakeV2Error> {
    let id = request.id.clone();
    if request.method == "session.shutdown" {
        shutdown(session, writer).await?;
        reply(writer, &id, Ok(json!({"accepted":true}))).await?;
        return Ok(true);
    }
    if request.method == "synthesis.cancel" && session.initialized {
        let outcome = cancel(session, &request, writer).await?;
        reply(writer, &id, outcome).await?;
        return Ok(false);
    }
    let outcome = if session.mode == SessionMode::Inspect {
        Err(ProtocolError::new(
            ErrorCode::WRONG_SESSION,
            "inspect sessions only shut down",
        ))
    } else if request.method == "session.initialize" {
        initialize(session, request)
    } else if !session.initialized {
        Err(ProtocolError::new(
            ErrorCode::INVALID_STATE,
            "session is not initialized",
        ))
    } else {
        match session.mode {
            SessionMode::Runtime => runtime(session, request, output_tx),
            _ => management(session, request, output_tx),
        }
    };
    match outcome {
        // The operation runs; its task answers later.
        Ok(None) => Ok(false),
        Ok(Some(result)) => reply(writer, &id, Ok(result)).await.map(|()| false),
        Err(error) => reply(writer, &id, Err(error)).await.map(|()| false),
    }
}

/// Shutdown cancels every active operation first (SPEC-V2 §12).
async fn shutdown<W: AsyncWrite + Unpin>(
    session: &mut Session,
    writer: &mut W,
) -> Result<(), FakeV2Error> {
    let mut active: Vec<_> = session.active.drain().collect();
    active.sort_by(|left, right| left.0.cmp(&right.0));
    for (id, active) in active {
        let _ = active.cancel.send(true);
        active.task.abort();
        if !active.cancelled
            && let Some(stream) = active.stream
        {
            send(writer, Frame::abort(stream)).await?;
            session.outbound.close(stream);
        }
        reply(writer, &id, Err(cancelled_error())).await?;
    }
    Ok(())
}

/// `ABORT`, then the cancel response, then later `cancelled` (SPEC-V2 §11).
async fn cancel<W: AsyncWrite + Unpin>(
    session: &mut Session,
    request: &Request,
    writer: &mut W,
) -> Result<Result<Value, ProtocolError>, FakeV2Error> {
    let params: SynthesisCancelParams = match request.params_as() {
        Ok(params) => params,
        Err(error) => return Ok(Err(error)),
    };
    let Some(active) = session.active.get_mut(&params.request_id) else {
        return Ok(Ok(json!({"accepted":false})));
    };
    if !active.cancelled {
        active.cancelled = true;
        let _ = active.cancel.send(true);
        if let Some(stream) = active.stream {
            send(writer, Frame::abort(stream)).await?;
            session.outbound.close(stream);
        }
    }
    Ok(Ok(json!({"accepted":true})))
}

fn initialize(session: &mut Session, request: Request) -> Result<Option<Value>, ProtocolError> {
    if session.initialized {
        return Err(ProtocolError::new(
            ErrorCode::INVALID_STATE,
            "session is already initialized",
        ));
    }
    let invalid = |message: &str| ProtocolError::new(ErrorCode::INVALID_MESSAGE, message);
    match session.mode {
        SessionMode::Runtime => {
            let params: RuntimeInitializeParamsV2 = request.params_as()?;
            let base = params.base;
            validate_roots(&base.data_dir, &base.cache_dir)?;
            let (options, max_slots) = split_options(base.provider_options)?;
            if base.limits.max_text_code_points == 0
                || base.limits.max_audio_bytes == 0
                || base.limits.synthesis_timeout_ms == 0
            {
                return Err(invalid("runtime limits must be positive"));
            }
            if !(MIN_STREAM_WINDOW..=MAX_STREAM_WINDOW)
                .contains(&params.initial_stream_window_bytes)
            {
                return Err(invalid("initial stream window is out of range"));
            }
            if base.accepted_audio_deliveries.is_empty()
                || has_duplicate_deliveries(&base.accepted_audio_deliveries)
            {
                return Err(invalid("audio delivery offer must be nonempty and unique"));
            }
            let supported = supported_audio_deliveries();
            let deliveries: Vec<_> = base
                .accepted_audio_deliveries
                .into_iter()
                .filter(|candidate| supported.contains(candidate))
                .collect();
            if deliveries.is_empty() {
                return Err(invalid("no compatible audio delivery was offered"));
            }
            let available = Slots::from([(SLOT_SYNTHESIS.to_owned(), max_slots)]);
            let slots = grant_session_slots(&params.slots, &available)?;
            let schema = utterance_options_schema();
            let digest = utterance_schema_digest(&schema).expect("static fake schema is valid");
            session.window = params.initial_stream_window_bytes;
            session.outbound = Outbound::new(Side::Provider, session.window);
            session.slots = slots.clone();
            session.runtime = Some(Runtime {
                deliveries: deliveries.clone(),
                options,
                max_text_code_points: base.limits.max_text_code_points,
                max_audio_bytes: base.limits.max_audio_bytes,
            });
            session.initialized = true;
            let result = RuntimeInitializeResultV2 {
                base: RuntimeInitializeResult {
                    ready: true,
                    audio_deliveries: deliveries,
                    utterance_options_schema: schema,
                    utterance_options_schema_digest: digest,
                },
                slots,
            };
            Ok(Some(
                serde_json::to_value(result).expect("serializable result"),
            ))
        }
        _ => {
            if request.params.contains_key("limits")
                || request.params.contains_key("accepted_audio_deliveries")
            {
                return Err(invalid(
                    "management initialization cannot negotiate runtime audio",
                ));
            }
            let params: ManagementInitializeParamsV2 = request.params_as()?;
            validate_roots(&params.data_dir, &params.cache_dir)?;
            let (options, _) = split_options(params.provider_options)?;
            let available = Slots::from([(SLOT_MANAGEMENT.to_owned(), MAX_MANAGEMENT_SLOTS)]);
            let slots = grant_session_slots(&params.slots, &available)?;
            session.management_delay_ms = options.management_delay_ms;
            session.slots = slots.clone();
            session.initialized = true;
            let result = ManagementInitializeResultV2 { ready: true, slots };
            Ok(Some(
                serde_json::to_value(result).expect("serializable result"),
            ))
        }
    }
}

/// Takes a slot of `class`, or answers `busy` (SPEC-V2 §9).
fn take_slot(session: &Session, class: &'static str) -> Result<(), ProtocolError> {
    let held = session
        .active
        .values()
        .filter(|active| active.class == class)
        .count() as u32;
    if held >= session.slots.get(class).copied().unwrap_or(0) {
        return Err(ProtocolError::new(
            ErrorCode::BUSY,
            "every slot of this class is in use",
        ));
    }
    Ok(())
}

fn spawn_operation<F>(
    session: &mut Session,
    id: String,
    class: &'static str,
    operation: impl FnOnce(watch::Receiver<bool>, Arc<Semaphore>) -> F,
) where
    F: Future<Output = ()> + Send + 'static,
{
    let (cancel, cancel_rx) = watch::channel(false);
    let credit = Arc::new(Semaphore::new(0));
    let task = tokio::spawn(operation(cancel_rx, credit.clone()));
    session.active.insert(
        id,
        Active {
            class,
            stream: None,
            cancelled: false,
            cancel,
            credit,
            task,
        },
    );
}

fn runtime(
    session: &mut Session,
    request: Request,
    output_tx: &mpsc::Sender<Output>,
) -> Result<Option<Value>, ProtocolError> {
    match request.method.as_str() {
        "runtime.health" => {
            require_empty(&request)?;
            Ok(Some(json!({"status":"ready"})))
        }
        "synthesis.start" => {
            take_slot(session, SLOT_SYNTHESIS)?;
            let params: SynthesisStartParams = request.params_as()?;
            let runtime = session.runtime.as_ref().expect("runtime initialized");
            if !runtime.deliveries.contains(&params.audio_delivery) {
                return Err(ProtocolError::new(
                    ErrorCode::UNSUPPORTED_AUDIO_DELIVERY,
                    "requested audio delivery is unavailable in this runtime",
                ));
            }
            if let Err(paths) =
                validate_utterance_options(&utterance_options_schema(), &params.utterance_options)
            {
                let mut error = ProtocolError::new(
                    ErrorCode::INVALID_UTTERANCE_OPTIONS,
                    "utterance options do not match the resolved schema",
                );
                error.details = Some(Map::from_iter([(
                    "paths".into(),
                    Value::Array(paths.into_iter().map(Value::String).collect()),
                )]));
                return Err(error);
            }
            if params.text.is_empty()
                || params.text.chars().count() as u64 > runtime.max_text_code_points
                || params.text.contains('\0')
            {
                return Err(ProtocolError::new(
                    ErrorCode::INVALID_TEXT,
                    "text is empty, too long, or unsupported",
                ));
            }
            let options = runtime.options.clone();
            let pcm_bytes = u64::from(options.frames)
                * u64::from(options.samples_per_frame)
                * u64::from(options.channels)
                * 2;
            let header = if params.audio_delivery.mode == DeliveryMode::Complete {
                44
            } else {
                0
            };
            if pcm_bytes + header > u64::from(runtime.max_audio_bytes) {
                return Err(ProtocolError::new(
                    ErrorCode::OUTPUT_TOO_LARGE,
                    "fake output exceeds the negotiated limit",
                ));
            }
            let tone = params
                .utterance_options
                .get("tone")
                .and_then(Value::as_str)
                .unwrap_or("neutral")
                .to_owned();
            let job = Job {
                id: request.id.clone(),
                delivery: params.audio_delivery,
                options,
                tone,
                text: params.text,
                output: output_tx.clone(),
            };
            spawn_operation(session, request.id, SLOT_SYNTHESIS, |cancel, credit| {
                synthesize(job, cancel, credit)
            });
            Ok(None)
        }
        method if is_management_method(method) => Err(ProtocolError::new(
            ErrorCode::WRONG_SESSION,
            "management method is unavailable in runtime session",
        )),
        _ => Err(ProtocolError::new(
            ErrorCode::METHOD_NOT_SUPPORTED,
            "unknown protocol method",
        )),
    }
}

fn management(
    session: &mut Session,
    request: Request,
    output_tx: &mpsc::Sender<Output>,
) -> Result<Option<Value>, ProtocolError> {
    match request.method.as_str() {
        "provider.validate" => {
            take_slot(session, SLOT_MANAGEMENT)?;
            require_empty(&request)?;
            Ok(Some(json!({"status":"ready","issues":[]})))
        }
        "catalog.items" => {
            take_slot(session, SLOT_MANAGEMENT)?;
            let params: CatalogItemsParams = request.params_as()?;
            if !valid_scope(&params.scope)
                || params.catalog_id != "voices"
                || !(1..=256).contains(&params.limit)
            {
                return Err(ProtocolError::new(
                    ErrorCode::INVALID_MESSAGE,
                    "catalog request is invalid",
                ));
            }
            // A slow read, so concurrent catalog reads overlap observably.
            let delay = Duration::from_millis(session.management_delay_ms);
            let output = output_tx.clone();
            let id = request.id.clone();
            spawn_operation(
                session,
                request.id,
                SLOT_MANAGEMENT,
                move |mut cancel, _| async move {
                    let outcome = if wait_or_cancel(delay, &mut cancel).await {
                        Outcome::Failed(cancelled_error())
                    } else {
                        let mut items = vec![catalog_item("neutral", "Neutral")];
                        if params.limit > 1 {
                            items.push(catalog_item("bright", "Bright"));
                        }
                        Outcome::Result(json!({"items":items}))
                    };
                    let _ = output.send(Output::Done { id, outcome }).await;
                },
            );
            Ok(None)
        }
        method if is_runtime_method(method) => Err(ProtocolError::new(
            ErrorCode::WRONG_SESSION,
            "runtime method is unavailable in management session",
        )),
        _ => Err(ProtocolError::new(
            ErrorCode::METHOD_NOT_SUPPORTED,
            "unknown protocol method",
        )),
    }
}

struct Job {
    id: String,
    delivery: AudioDelivery,
    options: FakeOptions,
    tone: String,
    text: String,
    output: mpsc::Sender<Output>,
}

impl Job {
    async fn done(self, outcome: Outcome) {
        let _ = self
            .output
            .send(Output::Done {
                id: self.id,
                outcome,
            })
            .await;
    }

    fn failure() -> Outcome {
        Outcome::Failed(ProtocolError::new(
            ErrorCode::SYNTHESIS_FAILED,
            "deterministic failure was requested",
        ))
    }
}

/// Waits for `bytes` of credit; `false` when cancelled first.
async fn take_credit(credit: &Semaphore, bytes: usize, cancel: &mut watch::Receiver<bool>) -> bool {
    if *cancel.borrow() {
        return false;
    }
    tokio::select! {
        permit = credit.acquire_many(bytes as u32) => {
            permit.expect("credit semaphore is never closed").forget();
            true
        }
        _ = cancel.changed() => false,
    }
}

async fn synthesize(job: Job, mut cancel: watch::Receiver<bool>, credit: Arc<Semaphore>) {
    let options = job.options.clone();
    let delay = |ms| Duration::from_millis(ms);
    if wait_or_cancel(delay(options.start_delay_ms), &mut cancel).await {
        return job.done(Outcome::Failed(cancelled_error())).await;
    }
    let format = PcmFormat {
        sample_rate_hz: options.sample_rate_hz,
        channels: options.channels,
    };
    let seed = job
        .text
        .chars()
        .fold(0_u16, |sum, value| sum.wrapping_add(value as u16))
        .wrapping_add(if job.tone == "bright" { 10_000 } else { 0 });
    let chunk = |frame: u32| {
        deterministic_pcm(
            format,
            options.samples_per_frame,
            seed.wrapping_add(frame as u16),
        )
    };
    let sample = Some((format.sample_rate_hz, format.channels));

    match job.delivery.mode {
        DeliveryMode::Complete => {
            for frame in 0..options.frames {
                if wait_or_cancel(delay(options.chunk_delay_ms), &mut cancel).await {
                    return job.done(Outcome::Failed(cancelled_error())).await;
                }
                if options.fail_after_frames == Some(frame + 1) {
                    return job.done(Job::failure()).await;
                }
            }
            let pcm: Vec<u8> = (0..options.frames).flat_map(chunk).collect();
            let wave = pcm16_wave(format, &pcm).expect("validated fake PCM");
            let content = StreamContent::audio(&job.delivery, sample, Some(wave.len() as u64));
            if job
                .output
                .send(Output::Open {
                    id: job.id.clone(),
                    content,
                })
                .await
                .is_err()
            {
                return;
            }
            for piece in wave.chunks(PIECE_BYTES) {
                if !take_credit(&credit, piece.len(), &mut cancel).await {
                    return job.done(Outcome::Failed(cancelled_error())).await;
                }
                let data = Output::Data {
                    id: job.id.clone(),
                    bytes: piece.to_vec(),
                };
                if job.output.send(data).await.is_err() {
                    return;
                }
            }
            job.done(Outcome::Audio).await;
        }
        DeliveryMode::Incremental => {
            let content = StreamContent::audio(&job.delivery, sample, None);
            if job
                .output
                .send(Output::Open {
                    id: job.id.clone(),
                    content,
                })
                .await
                .is_err()
            {
                return;
            }
            for frame in 0..options.frames {
                if options.fail_after_frames == Some(frame + 1) {
                    return job.done(Job::failure()).await;
                }
                // PIECE_BYTES keeps raw PCM sample-aligned (v1 §5.2).
                for piece in chunk(frame).chunks(PIECE_BYTES) {
                    if !take_credit(&credit, piece.len(), &mut cancel).await {
                        return job.done(Outcome::Failed(cancelled_error())).await;
                    }
                    let data = Output::Data {
                        id: job.id.clone(),
                        bytes: piece.to_vec(),
                    };
                    if job.output.send(data).await.is_err() {
                        return;
                    }
                }
                if wait_or_cancel(delay(options.chunk_delay_ms), &mut cancel).await {
                    return job.done(Outcome::Failed(cancelled_error())).await;
                }
            }
            job.done(Outcome::Audio).await;
        }
    }
}
