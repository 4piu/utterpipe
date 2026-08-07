//! Deterministic, engine-free provider used by conformance tests.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::audio::{PcmFormat, pcm16_wave};
use crate::framing::{Frame, FrameError, FrameKind, Limits, read_frame, write_frame};
use crate::json::parse_object;
use crate::message::{
    AudioMetadata, Capabilities, CatalogParams, DeliveryMode, ErrorCode, Event, HelloParams,
    HelloResult, InitializeParams, InitializeResult, PrepareApplyParams, PreparePlanParams,
    ProtocolError, ProviderIdentity, RemoveApplyParams, RemovePlanParams, RemoveResult, Request,
    Response, SessionMode, SynthesisResult, VoiceCatalogParams, validate_request_id,
};
use crate::store::{FakeStore, StoreError};
use crate::{PROTOCOL_ID, PROTOCOL_MAJOR};

pub const SLUG: &str = "fake";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const WAVE_FORMAT: &str = "audio/wav;codec=pcm_s16le";
const PCM_FORMAT: &str = "audio/pcm;codec=pcm_s16le";

#[derive(Debug, thiserror::Error)]
pub enum FakeProviderError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("failed to encode a protocol message: {0}")]
    Message(#[from] crate::message::MessageError),
    #[error("audio frames are provider-to-host only")]
    UnexpectedAudioInput,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FakeOptions {
    sample_rate_hz: u32,
    channels: u16,
    chunk_delay_ms: u64,
    start_delay_ms: u64,
    frames: u32,
    samples_per_frame: u32,
    fail_after_frames: Option<u32>,
    management_delay_ms: u64,
}

impl Default for FakeOptions {
    fn default() -> Self {
        Self {
            sample_rate_hz: 24_000,
            channels: 1,
            chunk_delay_ms: 15,
            start_delay_ms: 5,
            frames: 4,
            samples_per_frame: 240,
            fail_after_frames: None,
            management_delay_ms: 25,
        }
    }
}

impl FakeOptions {
    fn validate(&self) -> Result<(), ProtocolError> {
        PcmFormat {
            sample_rate_hz: self.sample_rate_hz,
            channels: self.channels,
        }
        .validate()
        .map_err(|_| {
            ProtocolError::new(ErrorCode::INVALID_OPTIONS, "audio format option is invalid")
        })?;
        if self.chunk_delay_ms > 1_000
            || self.start_delay_ms > 5_000
            || self.management_delay_ms > 5_000
            || !(1..=1_000).contains(&self.frames)
            || !(1..=48_000).contains(&self.samples_per_frame)
            || self
                .fail_after_frames
                .is_some_and(|frame| frame == 0 || frame > self.frames)
        {
            return Err(ProtocolError::new(
                ErrorCode::INVALID_OPTIONS,
                "fake provider option is outside its allowed range",
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct RuntimeConfig {
    delivery: DeliveryMode,
    options: FakeOptions,
    max_text_code_points: u64,
    max_audio_bytes: u32,
}

#[derive(Debug)]
struct Active {
    id: String,
    synthesis: bool,
    cancellation_accepted: bool,
    cancel: watch::Sender<bool>,
    task: JoinHandle<()>,
}

enum OperationOutput {
    Batch(Vec<Frame>),
    TerminalBatch(Vec<Frame>, String),
    Terminal(Response),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PlanKind {
    Prepare,
    Remove,
}

#[derive(Debug)]
struct Plan {
    id: String,
    kind: PlanKind,
    artifacts: Vec<String>,
}

#[derive(Default)]
struct State {
    session: Option<SessionMode>,
    initialized: bool,
    runtime: Option<RuntimeConfig>,
    data_dir: Option<String>,
    management_delay_ms: u64,
    plans: Vec<Plan>,
    active: Option<Active>,
}

/// Runs the fake provider over arbitrary byte streams.
pub async fn run<R, W>(reader: R, mut writer: W) -> Result<(), FakeProviderError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let (input_tx, mut input_rx) = mpsc::channel(8);
    let reader_task = tokio::spawn(read_requests(reader, input_tx));
    let (operation_tx, mut operation_rx) = mpsc::channel(4);
    let mut state = State::default();

    loop {
        tokio::select! {
            output = operation_rx.recv(), if state.active.is_some() => {
                if let Some(output) = output {
                    match output {
                        OperationOutput::Batch(frames) => {
                            if !state.active.as_ref().is_some_and(|active| active.cancellation_accepted) {
                                for frame in frames {
                                    write_frame(&mut writer, &frame, Limits::default()).await?;
                                }
                            }
                        }
                        OperationOutput::TerminalBatch(frames, id) => {
                            let cancelled = state.active.as_ref().is_some_and(|active| {
                                active.id == id && active.cancellation_accepted
                            });
                            if cancelled {
                                let response = Response::error(
                                    &id,
                                    ProtocolError::new(ErrorCode::CANCELLED, "operation was cancelled"),
                                );
                                write_frame(&mut writer, &response.to_frame()?, Limits::default()).await?;
                            } else {
                                for frame in frames {
                                    write_frame(&mut writer, &frame, Limits::default()).await?;
                                }
                            }
                            if state.active.as_ref().is_some_and(|active| active.id == id) {
                                state.active.take();
                            }
                        }
                        OperationOutput::Terminal(response) => {
                            let matches_active = state.active.as_ref().is_some_and(|active| active.id == response.id);
                            let cancelled = state.active.as_ref().is_some_and(|active| {
                                active.id == response.id && active.cancellation_accepted
                            });
                            let response = if cancelled {
                                Response::error(
                                    response.id,
                                    ProtocolError::new(ErrorCode::CANCELLED, "operation was cancelled"),
                                )
                            } else {
                                response
                            };
                            write_frame(&mut writer, &response.to_frame()?, Limits::default()).await?;
                            if matches_active {
                                state.active.take();
                            }
                        }
                    }
                }
            }
            input = input_rx.recv() => {
                let Some(input) = input else {
                    cancel_active(&mut state);
                    break;
                };
                let frame = input?;
                if frame.kind != FrameKind::Control {
                    return Err(FakeProviderError::UnexpectedAudioInput);
                }
                let request = match Request::parse(&frame.payload) {
                    Ok(request) => request,
                    Err(_) => {
                        if let Some(id) = recover_request_id(&frame.payload) {
                            let response = Response::error(
                                id,
                                ProtocolError::new(ErrorCode::INVALID_MESSAGE, "control envelope is malformed"),
                            );
                            write_frame(&mut writer, &response.to_frame()?, Limits::default()).await?;
                            continue;
                        }
                        // Duplicate keys or invalid JSON leave no trustworthy response ID.
                        cancel_active(&mut state);
                        break;
                    }
                };
                let action = handle_request(&mut state, request, operation_tx.clone()).await?;
                for frame in action.frames {
                    write_frame(&mut writer, &frame, Limits::default()).await?;
                }
                if action.shutdown {
                    break;
                }
            }
        }
    }
    reader_task.abort();
    Ok(())
}

fn recover_request_id(payload: &[u8]) -> Option<String> {
    let object = parse_object(payload).ok()?;
    let id = object.get("id")?.as_str()?;
    validate_request_id(id).ok()?;
    Some(id.to_owned())
}

async fn read_requests<R: AsyncRead + Unpin>(
    mut reader: R,
    sender: mpsc::Sender<Result<Frame, FrameError>>,
) {
    loop {
        let frame = read_frame(&mut reader, Limits::default()).await;
        match frame {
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

struct Action {
    frames: Vec<Frame>,
    shutdown: bool,
}

impl Action {
    fn response(response: Response) -> Result<Self, FakeProviderError> {
        Ok(Self {
            frames: vec![response.to_frame()?],
            shutdown: false,
        })
    }
}

async fn handle_request(
    state: &mut State,
    request: Request,
    operation_tx: mpsc::Sender<OperationOutput>,
) -> Result<Action, FakeProviderError> {
    if request.method == "session.shutdown" && state.session.is_some() {
        let mut frames = Vec::new();
        if let Some(active) = state.active.take() {
            let _ = active.cancel.send(true);
            active.task.abort();
            frames.push(
                Response::error(
                    active.id,
                    ProtocolError::new(ErrorCode::CANCELLED, "operation was cancelled by shutdown"),
                )
                .to_frame()?,
            );
        }
        frames.push(Response::success(request.id, json!({"accepted":true}))?.to_frame()?);
        return Ok(Action {
            frames,
            shutdown: true,
        });
    }

    if let Some(active) = state.active.as_mut() {
        if request.method == "synthesis.cancel" && active.synthesis {
            return cancel_request(active, request);
        }
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(ErrorCode::BUSY, "provider has an active operation"),
        ));
    }

    if state.session.is_none() {
        return hello(state, request);
    }

    if request.method == "protocol.hello" {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(ErrorCode::INVALID_STATE, "hello has already completed"),
        ));
    }
    if request.method == "session.initialize" {
        return initialize(state, request);
    }
    if state.session == Some(SessionMode::Inspect) {
        let (code, message) =
            if is_runtime_method(&request.method) || is_management_method(&request.method) {
                (
                    ErrorCode::WRONG_SESSION,
                    "method is unavailable in inspect session",
                )
            } else {
                (ErrorCode::METHOD_NOT_SUPPORTED, "unknown protocol method")
            };
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(code, message),
        ));
    }
    if !state.initialized {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(ErrorCode::INVALID_STATE, "session is not initialized"),
        ));
    }

    match state.session.expect("hello set session") {
        SessionMode::Inspect => unreachable!("inspect handled before initialization check"),
        SessionMode::Runtime => handle_runtime(state, request, operation_tx),
        SessionMode::Management => handle_management(state, request, operation_tx),
    }
}

fn hello(state: &mut State, request: Request) -> Result<Action, FakeProviderError> {
    if request.method != "protocol.hello" {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::INVALID_STATE,
                "first request must be protocol.hello",
            ),
        ));
    }
    let params: HelloParams = match request.params_as() {
        Ok(params) => params,
        Err(error) => return Action::response(Response::error(request.id, error)),
    };
    if params.protocol != PROTOCOL_ID || !params.versions.contains(&PROTOCOL_MAJOR) {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::UNSUPPORTED_PROTOCOL,
                "protocol major 1 was not offered",
            ),
        ));
    }
    state.session = Some(params.session);
    let result = HelloResult {
        protocol: PROTOCOL_ID.into(),
        version: PROTOCOL_MAJOR,
        provider: ProviderIdentity {
            slug: SLUG.into(),
            name: "UtterPipe deterministic fake".into(),
            vendor: "UtterPipe contributors".into(),
            version: VERSION.into(),
        },
        capabilities: Capabilities {
            synthesis: true,
            cancellation: true,
            model_catalog: true,
            voice_catalog: true,
            prepare: true,
            remove: true,
            voice_import: false,
        },
        delivery_modes: vec![DeliveryMode::Complete, DeliveryMode::Incremental],
        audio_formats: vec![WAVE_FORMAT.into(), PCM_FORMAT.into()],
        options_schema: Some(options_schema()),
    };
    Action::response(Response::success(request.id, result)?)
}

fn initialize(state: &mut State, request: Request) -> Result<Action, FakeProviderError> {
    if state.initialized {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(ErrorCode::INVALID_STATE, "session is already initialized"),
        ));
    }
    if state.session == Some(SessionMode::Inspect) {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::WRONG_SESSION,
                "inspect sessions cannot initialize",
            ),
        ));
    }
    let params: InitializeParams = match request.params_as() {
        Ok(params) => params,
        Err(error) => return Action::response(Response::error(request.id, error)),
    };
    if !Path::new(&params.data_dir).is_absolute()
        || !Path::new(&params.cache_dir).is_absolute()
        || params.data_dir == params.cache_dir
    {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::INVALID_MESSAGE,
                "data and cache paths must be distinct and absolute",
            ),
        ));
    }
    if state.session == Some(SessionMode::Runtime)
        && (params.selection.model_id.is_empty() || params.selection.voice_id.is_empty())
    {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::INVALID_SELECTION,
                "runtime model and voice must be selected",
            ),
        ));
    }
    if params.selection.model_id != "fake" && !params.selection.model_id.is_empty() {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::INVALID_SELECTION,
                "fake provider model must be 'fake'",
            ),
        ));
    }
    if params.selection.voice_id != "default" && !params.selection.voice_id.is_empty() {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::INVALID_SELECTION,
                "fake provider voice must be 'default'",
            ),
        ));
    }
    let options: FakeOptions = match serde_json::from_value(Value::Object(params.options)) {
        Ok(options) => options,
        Err(_) => {
            return Action::response(Response::error(
                request.id,
                ProtocolError::new(
                    ErrorCode::INVALID_OPTIONS,
                    "fake provider options are invalid",
                ),
            ));
        }
    };
    if let Err(error) = options.validate() {
        return Action::response(Response::error(request.id, error));
    }
    if params.limits.max_text_code_points == 0 || params.limits.max_audio_bytes == 0 {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::INVALID_MESSAGE,
                "runtime limits must be positive",
            ),
        ));
    }
    let choice = params
        .accepted_delivery_modes
        .iter()
        .find_map(|mode| match mode {
            DeliveryMode::Complete
                if params
                    .accepted_audio_formats
                    .iter()
                    .any(|item| item == WAVE_FORMAT) =>
            {
                Some((DeliveryMode::Complete, WAVE_FORMAT))
            }
            DeliveryMode::Incremental
                if params
                    .accepted_audio_formats
                    .iter()
                    .any(|item| item == PCM_FORMAT) =>
            {
                Some((DeliveryMode::Incremental, PCM_FORMAT))
            }
            _ => None,
        });
    let Some((delivery_mode, audio_format)) = choice else {
        return Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::INVALID_MESSAGE,
                "no compatible audio delivery was offered",
            ),
        ));
    };
    state.initialized = true;
    state.data_dir = Some(params.data_dir);
    state.management_delay_ms = options.management_delay_ms;
    if state.session == Some(SessionMode::Runtime) {
        state.runtime = Some(RuntimeConfig {
            delivery: delivery_mode,
            options,
            max_text_code_points: params.limits.max_text_code_points,
            max_audio_bytes: params.limits.max_audio_bytes,
        });
    }
    Action::response(Response::success(
        request.id,
        InitializeResult {
            ready: true,
            delivery_mode,
            audio_format: audio_format.into(),
            options_schema_version: 1,
        },
    )?)
}

fn handle_runtime(
    state: &mut State,
    request: Request,
    operation_tx: mpsc::Sender<OperationOutput>,
) -> Result<Action, FakeProviderError> {
    match request.method.as_str() {
        "runtime.health" => {
            if let Err(error) = require_empty(&request) {
                Action::response(Response::error(request.id, error))
            } else {
                Action::response(Response::success(request.id, json!({"status":"ready"}))?)
            }
        }
        "synthesis.start" => {
            #[derive(Deserialize)]
            struct Params {
                text: String,
            }
            let params: Params = match request.params_as() {
                Ok(params) => params,
                Err(error) => return Action::response(Response::error(request.id, error)),
            };
            let runtime = state.runtime.as_ref().expect("runtime initialized");
            if params.text.is_empty()
                || params.text.chars().count() as u64 > runtime.max_text_code_points
                || params.text.contains('\0')
            {
                return Action::response(Response::error(
                    request.id,
                    ProtocolError::new(
                        ErrorCode::INVALID_TEXT,
                        "text is empty, too long, or unsupported",
                    ),
                ));
            }
            let projected_pcm = u64::from(runtime.options.frames)
                * u64::from(runtime.options.samples_per_frame)
                * u64::from(runtime.options.channels)
                * 2;
            let projected = projected_pcm
                + if runtime.delivery == DeliveryMode::Complete {
                    44
                } else {
                    0
                };
            if projected > u64::from(runtime.max_audio_bytes) {
                return Action::response(Response::error(
                    request.id,
                    ProtocolError::new(
                        ErrorCode::OUTPUT_TOO_LARGE,
                        "fake output exceeds the negotiated limit",
                    ),
                ));
            }
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let id = request.id;
            let task = tokio::spawn(synthesize(
                id.clone(),
                runtime.delivery,
                runtime.options.clone(),
                params.text,
                cancel_rx,
                operation_tx,
            ));
            state.active = Some(Active {
                id,
                synthesis: true,
                cancellation_accepted: false,
                cancel: cancel_tx,
                task,
            });
            Ok(Action {
                frames: Vec::new(),
                shutdown: false,
            })
        }
        "synthesis.cancel" => {
            Action::response(Response::success(request.id, json!({"accepted":false}))?)
        }
        _ if is_management_method(&request.method) => Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::WRONG_SESSION,
                "management method is unavailable in runtime session",
            ),
        )),
        _ => Action::response(Response::error(
            request.id,
            ProtocolError::new(ErrorCode::METHOD_NOT_SUPPORTED, "unknown protocol method"),
        )),
    }
}

fn handle_management(
    state: &mut State,
    request: Request,
    operation_tx: mpsc::Sender<OperationOutput>,
) -> Result<Action, FakeProviderError> {
    match request.method.as_str() {
        "provider.validate" => {
            if let Err(error) = require_empty(&request) {
                Action::response(Response::error(request.id, error))
            } else {
                Action::response(Response::success(
                    request.id,
                    json!({"status":"ready","issues":[]}),
                )?)
            }
        }
        "catalog.models" => {
            let params: CatalogParams = match request.params_as() {
                Ok(params) => params,
                Err(error) => return Action::response(Response::error(request.id, error)),
            };
            if !valid_scope(&params.scope) {
                return Action::response(Response::error(
                    request.id,
                    ProtocolError::new(ErrorCode::INVALID_MESSAGE, "catalog scope is invalid"),
                ));
            }
            Action::response(Response::success(
                request.id,
                json!({"models":[model_descriptor()]}),
            )?)
        }
        "catalog.voices" => {
            let params: VoiceCatalogParams = match request.params_as() {
                Ok(params) => params,
                Err(error) => return Action::response(Response::error(request.id, error)),
            };
            if !valid_scope(&params.scope) || params.model_id != "fake" {
                return Action::response(Response::error(
                    request.id,
                    ProtocolError::new(
                        ErrorCode::INVALID_SELECTION,
                        "voice catalog selection is invalid",
                    ),
                ));
            }
            Action::response(Response::success(
                request.id,
                json!({"voices":[voice_descriptor()]}),
            )?)
        }
        "prepare.plan" => {
            let _params: PreparePlanParams = match request.params_as() {
                Ok(params) => params,
                Err(error) => return Action::response(Response::error(request.id, error)),
            };
            let plan_id = format!("prepare-{}", state.plans.len() + 1);
            state.plans.push(Plan {
                id: plan_id.clone(),
                kind: PlanKind::Prepare,
                artifacts: vec!["model:fake".into(), "voice:default".into()],
            });
            Action::response(Response::success(
                request.id,
                json!({
                    "plan_id":plan_id,
                    "summary":"Install deterministic fake artifact",
                    "actions":[{"kind":"install","artifact":"model:fake","download_bytes":0,"installed_bytes":4}],
                    "licenses":[]
                }),
            )?)
        }
        "prepare.apply" => {
            let params: PrepareApplyParams = match request.params_as() {
                Ok(params) => params,
                Err(error) => return Action::response(Response::error(request.id, error)),
            };
            let Some(index) = state
                .plans
                .iter()
                .position(|plan| plan.id == params.plan_id && plan.kind == PlanKind::Prepare)
            else {
                return Action::response(Response::error(
                    request.id,
                    ProtocolError::new(
                        ErrorCode::PLAN_STALE,
                        "preparation plan is unknown or stale",
                    ),
                ));
            };
            let data_dir = state
                .data_dir
                .as_ref()
                .expect("initialized data dir")
                .clone();
            let installed = state.plans.remove(index).artifacts;
            let id = request.id;
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let task = tokio::spawn(prepare_fake_artifact(
                id.clone(),
                data_dir,
                installed,
                state.management_delay_ms,
                cancel_rx,
                operation_tx,
            ));
            state.active = Some(Active {
                id,
                synthesis: false,
                cancellation_accepted: false,
                cancel: cancel_tx,
                task,
            });
            Ok(Action {
                frames: Vec::new(),
                shutdown: false,
            })
        }
        "remove.plan" => {
            let params: RemovePlanParams = match request.params_as() {
                Ok(params) => params,
                Err(error) => return Action::response(Response::error(request.id, error)),
            };
            let exact_fake_assets = params.artifacts.len() == 2
                && params.artifacts.iter().any(|item| item == "model:fake")
                && params.artifacts.iter().any(|item| item == "voice:default");
            let valid_selection = if params.purge {
                params.artifacts.is_empty()
            } else {
                exact_fake_assets
            };
            if !valid_selection
                || params.artifacts.iter().any(String::is_empty)
                || has_duplicates(&params.artifacts)
                || params
                    .artifacts
                    .iter()
                    .any(|item| item != "model:fake" && item != "voice:default")
            {
                return Action::response(Response::error(
                    request.id,
                    ProtocolError::new(
                        ErrorCode::INVALID_SELECTION,
                        "removal selection is invalid",
                    ),
                ));
            }
            let artifacts = if params.purge {
                vec!["model:fake".into(), "voice:default".into()]
            } else {
                params.artifacts
            };
            let plan_id = format!("remove-{}", state.plans.len() + 1);
            state.plans.push(Plan {
                id: plan_id.clone(),
                kind: PlanKind::Remove,
                artifacts: artifacts.clone(),
            });
            let actions: Vec<_> = artifacts
                .iter()
                .map(|artifact| json!({"kind":"remove","artifact":artifact,"reclaimed_bytes":0}))
                .collect();
            Action::response(Response::success(
                request.id,
                json!({"plan_id":plan_id,"summary":"Remove deterministic fake artifacts","actions":actions}),
            )?)
        }
        "remove.apply" => {
            let params: RemoveApplyParams = match request.params_as() {
                Ok(params) => params,
                Err(error) => return Action::response(Response::error(request.id, error)),
            };
            let Some(index) = state
                .plans
                .iter()
                .position(|plan| plan.id == params.plan_id && plan.kind == PlanKind::Remove)
            else {
                return Action::response(Response::error(
                    request.id,
                    ProtocolError::new(ErrorCode::PLAN_STALE, "removal plan is unknown or stale"),
                ));
            };
            let data_dir = state.data_dir.as_deref().expect("initialized data dir");
            if let Err(error) =
                FakeStore::management(data_dir).and_then(|store| store.remove_active())
            {
                return Action::response(Response::error(request.id, store_error(error)));
            }
            let removed = state.plans.remove(index).artifacts;
            Action::response(Response::success(
                request.id,
                RemoveResult {
                    status: "ready".into(),
                    removed,
                },
            )?)
        }
        "voice.import" => Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::METHOD_NOT_SUPPORTED,
                "voice import is not supported",
            ),
        )),
        _ if is_runtime_method(&request.method) => Action::response(Response::error(
            request.id,
            ProtocolError::new(
                ErrorCode::WRONG_SESSION,
                "runtime method is unavailable in management session",
            ),
        )),
        _ => Action::response(Response::error(
            request.id,
            ProtocolError::new(ErrorCode::METHOD_NOT_SUPPORTED, "unknown protocol method"),
        )),
    }
}

fn cancel_request(active: &mut Active, request: Request) -> Result<Action, FakeProviderError> {
    #[derive(Deserialize)]
    struct Params {
        request_id: String,
    }
    let params: Params = match request.params_as() {
        Ok(params) => params,
        Err(error) => return Action::response(Response::error(request.id, error)),
    };
    if params.request_id != active.id {
        return Action::response(Response::success(request.id, json!({"accepted":false}))?);
    }
    let _ = active.cancel.send(true);
    active.cancellation_accepted = true;
    Action::response(Response::success(request.id, json!({"accepted":true}))?)
}

async fn synthesize(
    id: String,
    delivery: DeliveryMode,
    options: FakeOptions,
    text: String,
    mut cancel: watch::Receiver<bool>,
    sender: mpsc::Sender<OperationOutput>,
) {
    if wait_or_cancel(Duration::from_millis(options.start_delay_ms), &mut cancel).await {
        send_cancelled(&sender, id).await;
        return;
    }
    let format = PcmFormat {
        sample_rate_hz: options.sample_rate_hz,
        channels: options.channels,
    };
    let seed = text
        .chars()
        .fold(0_u16, |sum, value| sum.wrapping_add(value as u16));
    let chunks: Vec<Vec<u8>> = (0..options.frames)
        .map(|frame| {
            deterministic_pcm(
                format,
                options.samples_per_frame,
                seed.wrapping_add(frame as u16),
            )
        })
        .collect();

    match delivery {
        DeliveryMode::Complete => {
            for frame in 0..options.frames {
                if wait_or_cancel(Duration::from_millis(options.chunk_delay_ms), &mut cancel).await
                {
                    send_cancelled(&sender, id).await;
                    return;
                }
                if options.fail_after_frames == Some(frame + 1) {
                    send_failed(&sender, id).await;
                    return;
                }
            }
            let pcm: Vec<u8> = chunks.into_iter().flatten().collect();
            let wave = pcm16_wave(format, &pcm).expect("validated fake PCM");
            let response = Response::success(
                &id,
                SynthesisResult {
                    audio: AudioMetadata {
                        format: WAVE_FORMAT.into(),
                        byte_length: wave.len() as u64,
                        sample_rate_hz: Some(format.sample_rate_hz),
                        channels: Some(format.channels),
                        frame_count: None,
                    },
                },
            )
            .expect("serializable fake result");
            let _ = sender
                .send(OperationOutput::TerminalBatch(
                    vec![
                        response.to_frame().expect("serializable fake response"),
                        Frame::audio(wave),
                    ],
                    id,
                ))
                .await;
        }
        DeliveryMode::Incremental => {
            let begin = Event::new(
                "synthesis.audio_begin",
                json!({
                    "request_id":id,
                    "format":PCM_FORMAT,
                    "sample_rate_hz":format.sample_rate_hz,
                    "channels":format.channels
                }),
            )
            .expect("serializable fake event");
            for (index, chunk) in chunks.into_iter().enumerate() {
                if *cancel.borrow() {
                    send_cancelled(&sender, id).await;
                    return;
                }
                if options.fail_after_frames == Some(index as u32 + 1) {
                    send_failed(&sender, id).await;
                    return;
                }
                let output = if index == 0 {
                    OperationOutput::Batch(vec![
                        begin.to_frame().expect("serializable fake event"),
                        Frame::audio(chunk),
                    ])
                } else {
                    OperationOutput::Batch(vec![Frame::audio(chunk)])
                };
                if sender.send(output).await.is_err() {
                    return;
                }
                if wait_or_cancel(Duration::from_millis(options.chunk_delay_ms), &mut cancel).await
                {
                    send_cancelled(&sender, id).await;
                    return;
                }
            }
            let bytes = u64::from(options.frames)
                * u64::from(options.samples_per_frame)
                * u64::from(options.channels)
                * 2;
            let response = Response::success(
                &id,
                SynthesisResult {
                    audio: AudioMetadata {
                        format: PCM_FORMAT.into(),
                        byte_length: bytes,
                        sample_rate_hz: Some(format.sample_rate_hz),
                        channels: Some(format.channels),
                        frame_count: Some(u64::from(options.frames)),
                    },
                },
            )
            .expect("serializable fake result");
            let _ = sender.send(OperationOutput::Terminal(response)).await;
        }
    }
}

async fn prepare_fake_artifact(
    id: String,
    data_dir: String,
    installed: Vec<String>,
    delay_ms: u64,
    mut cancel: watch::Receiver<bool>,
    sender: mpsc::Sender<OperationOutput>,
) {
    if wait_or_cancel(Duration::from_millis(delay_ms), &mut cancel).await {
        send_cancelled(&sender, id).await;
        return;
    }
    let response = match FakeStore::management(data_dir)
        .and_then(|store| store.install_and_activate("v1", b"fake"))
    {
        Ok(()) => Response::success(&id, json!({"status":"ready","installed":installed}))
            .expect("serializable fake preparation result"),
        Err(error) => Response::error(id.clone(), store_error(error)),
    };
    let _ = sender.send(OperationOutput::Terminal(response)).await;
}

async fn wait_or_cancel(duration: Duration, cancel: &mut watch::Receiver<bool>) -> bool {
    if *cancel.borrow() {
        return true;
    }
    tokio::select! {
        () = tokio::time::sleep(duration) => false,
        result = cancel.changed() => result.is_ok() && *cancel.borrow(),
    }
}

async fn send_cancelled(sender: &mpsc::Sender<OperationOutput>, id: String) {
    let _ = sender
        .send(OperationOutput::Terminal(Response::error(
            id,
            ProtocolError::new(ErrorCode::CANCELLED, "synthesis was cancelled"),
        )))
        .await;
}

async fn send_failed(sender: &mpsc::Sender<OperationOutput>, id: String) {
    let _ = sender
        .send(OperationOutput::Terminal(Response::error(
            id,
            ProtocolError::new(
                ErrorCode::SYNTHESIS_FAILED,
                "deterministic failure was requested",
            ),
        )))
        .await;
}

fn cancel_active(state: &mut State) {
    if let Some(active) = state.active.take() {
        let _ = active.cancel.send(true);
        active.task.abort();
    }
}

fn deterministic_pcm(format: PcmFormat, samples: u32, seed: u16) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(samples as usize * usize::from(format.channels) * 2);
    for index in 0..samples {
        let sample = seed.wrapping_add(index as u16).to_le_bytes();
        for _ in 0..format.channels {
            pcm.extend_from_slice(&sample);
        }
    }
    pcm
}

fn require_empty(request: &Request) -> Result<(), ProtocolError> {
    if request.params.is_empty() {
        Ok(())
    } else {
        Err(ProtocolError::new(
            ErrorCode::INVALID_MESSAGE,
            "request parameters must be empty",
        ))
    }
}

fn valid_scope(scope: &str) -> bool {
    matches!(scope, "installed" | "available" | "all")
}

fn has_duplicates(items: &[String]) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(index, item)| items[..index].contains(item))
}

fn is_runtime_method(method: &str) -> bool {
    matches!(
        method,
        "runtime.health" | "synthesis.start" | "synthesis.cancel"
    )
}

fn is_management_method(method: &str) -> bool {
    matches!(
        method,
        "provider.validate"
            | "catalog.models"
            | "catalog.voices"
            | "prepare.plan"
            | "prepare.apply"
            | "remove.plan"
            | "remove.apply"
            | "voice.import"
    )
}

fn options_schema() -> Value {
    json!({
        "$schema":"https://json-schema.org/draft/2020-12/schema",
        "type":"object",
        "additionalProperties":false,
        "properties":{
            "sample_rate_hz":{"type":"integer","minimum":8000,"maximum":96000,"default":24000},
            "channels":{"type":"integer","minimum":1,"maximum":2,"default":1},
            "chunk_delay_ms":{"type":"integer","minimum":0,"maximum":1000,"default":15},
            "start_delay_ms":{"type":"integer","minimum":0,"maximum":5000,"default":5},
            "frames":{"type":"integer","minimum":1,"maximum":1000,"default":4},
            "samples_per_frame":{"type":"integer","minimum":1,"maximum":48000,"default":240},
            "fail_after_frames":{"type":["integer","null"],"minimum":1},
            "management_delay_ms":{"type":"integer","minimum":0,"maximum":5000,"default":25}
        }
    })
}

fn model_descriptor() -> Value {
    json!({
        "id":"fake","name":"Deterministic fake model","version":"1",
        "status":"embedded","languages":["und"],"download_bytes":0,"installed_bytes":0,
        "license":{"id":"Apache-2.0","url":"https://www.apache.org/licenses/LICENSE-2.0","requires_acceptance":false}
    })
}

fn voice_descriptor() -> Value {
    json!({
        "id":"default","name":"Deterministic default","status":"embedded","kind":"embedded",
        "languages":["und"],
        "license":{"id":"Apache-2.0","url":"https://www.apache.org/licenses/LICENSE-2.0","requires_acceptance":false}
    })
}

pub fn store_error(error: StoreError) -> ProtocolError {
    match error {
        StoreError::Busy => {
            ProtocolError::new(ErrorCode::RESOURCE_BUSY, "shared provider data is busy")
        }
        StoreError::Missing => {
            ProtocolError::new(ErrorCode::MODEL_MISSING, "fake artifact is not installed")
        }
        StoreError::InvalidVersion => {
            ProtocolError::new(ErrorCode::INTEGRITY_ERROR, "artifact version is invalid")
        }
        StoreError::Io(_) => {
            ProtocolError::new(ErrorCode::INTERNAL, "provider storage operation failed")
        }
    }
}

/// Creates an installed fake-store version for shared-store conformance tests.
pub fn prepare_fake_store(path: &Path, version: &str) -> Result<(), ProtocolError> {
    FakeStore::management(path)
        .and_then(|store| store.install_and_activate(version, b"fake"))
        .map_err(store_error)
}
