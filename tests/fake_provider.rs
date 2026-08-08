use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use utterpipe::client::{HostError, SynthesisTracker};
use utterpipe::framing::{Frame, FrameKind, Limits, read_frame, write_frame};
use utterpipe::json::parse_object;
use utterpipe::message::{
    AudioDelivery, Capability, CatalogItemsResult, DeliveryMode, ErrorCode, Event, HelloResult,
    ManagementInitializeResult, RemoveResult, Request, Response, RuntimeInitializeResult,
};
use utterpipe::schema::verify_utterance_schema_digest;

const FAKE: &str = env!("CARGO_BIN_EXE_utterpipe-fake");
const CONFORMANCE: &str = env!("CARGO_BIN_EXE_utterpipe-conformance");

struct Harness {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    temporary: TempDir,
    delivery: Option<AudioDelivery>,
}

impl Harness {
    async fn spawn() -> Self {
        let mut child = Command::new(FAKE)
            .arg("protocol")
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        Self {
            child,
            input,
            output,
            temporary: tempfile::tempdir().unwrap(),
            delivery: None,
        }
    }

    async fn send(&mut self, request: Request) {
        write_frame(
            &mut self.input,
            &request.to_frame().unwrap(),
            Limits::default(),
        )
        .await
        .unwrap();
    }

    async fn next(&mut self) -> Frame {
        tokio::time::timeout(
            Duration::from_secs(3),
            read_frame(&mut self.output, Limits::default()),
        )
        .await
        .expect("provider timed out")
        .unwrap()
        .expect("provider exited")
    }

    async fn response(&mut self, id: &str) -> Response {
        let frame = self.next().await;
        assert_eq!(frame.kind, FrameKind::Control);
        let response = Response::parse(&frame.payload).unwrap();
        assert_eq!(response.id, id);
        response
    }

    async fn hello(&mut self, session: &str) -> HelloResult {
        self.send(
            Request::new(
                "hello",
                "protocol.hello",
                json!({
                    "protocol":"utterpipe.tts","versions":[1],"expected_provider":"fake",
                    "session":session,"utterance_schema_profiles":["utterpipe.utterance-options/1"],
                    "host":{"name":"tests","version":"1.0.0"}
                }),
            )
            .unwrap(),
        )
        .await;
        success(self.response("hello").await)
    }

    async fn initialize(&mut self, delivery: DeliveryMode, options: Value, max_audio_bytes: u32) {
        let data_dir = self.temporary.path().join("data");
        let cache_dir = self.temporary.path().join("cache");
        let (delivery_name, format) = match delivery {
            DeliveryMode::Complete => ("complete", "audio/wav;codec=pcm_s16le"),
            DeliveryMode::Incremental => ("incremental", "audio/pcm;codec=pcm_s16le"),
        };
        self.send(
            Request::new(
                "init",
                "session.initialize",
                json!({
                    "data_dir":data_dir,"cache_dir":cache_dir,"provider_options":options,
                    "limits":{"max_text_code_points":100,"max_audio_bytes":max_audio_bytes,"synthesis_timeout_ms":3000},
                    "accepted_audio_deliveries":[{"mode":delivery_name,"format":format}]
                }),
            )
            .unwrap(),
        )
        .await;
        let initialized: RuntimeInitializeResult = success(self.response("init").await);
        assert!(initialized.ready);
        assert_eq!(initialized.audio_deliveries.len(), 1);
        assert_eq!(initialized.audio_deliveries[0].mode, delivery);
        self.delivery = Some(initialized.audio_deliveries[0].clone());
        verify_utterance_schema_digest(
            &initialized.utterance_options_schema,
            &initialized.utterance_options_schema_digest,
        )
        .unwrap();
    }

    async fn initialize_management(&mut self, options: Value) {
        let data_dir = self.temporary.path().join("data");
        let cache_dir = self.temporary.path().join("cache");
        self.send(
            Request::new(
                "init",
                "session.initialize",
                json!({
                    "data_dir":data_dir,"cache_dir":cache_dir,"provider_options":options
                }),
            )
            .unwrap(),
        )
        .await;
        let initialized: ManagementInitializeResult = success(self.response("init").await);
        assert!(initialized.ready);
    }

    async fn synthesize(&mut self, id: &str) -> Result<SynthesisTracker, HostError> {
        let delivery = self.delivery.clone().expect("runtime initialized");
        self.send(
            Request::new(
                id,
                "synthesis.start",
                json!({"text":"hello","audio_delivery":delivery}),
            )
            .unwrap(),
        )
        .await;
        let mut tracker = SynthesisTracker::new(id, 1_048_576);
        while !tracker.is_done() {
            let frame = self.next().await;
            match frame.kind {
                FrameKind::Audio => tracker.accept_audio(&frame)?,
                FrameKind::Control => {
                    let object = parse_object(&frame.payload).unwrap();
                    match object.get("kind").and_then(Value::as_str) {
                        Some("event") => {
                            tracker.accept_event(&Event::parse(&frame.payload).unwrap())?
                        }
                        Some("response") => {
                            tracker.accept_response(&Response::parse(&frame.payload).unwrap())?;
                        }
                        other => panic!("unexpected envelope {other:?}"),
                    }
                }
            }
        }
        Ok(tracker)
    }

    async fn shutdown(mut self) {
        self.send(Request::new("stop", "session.shutdown", json!({})).unwrap())
            .await;
        let response = self.response("stop").await;
        assert_eq!(response.outcome.unwrap(), json!({"accepted":true}));
        drop(self.input);
        let status = tokio::time::timeout(Duration::from_secs(2), self.child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success());
    }
}

fn success<T: DeserializeOwned>(response: Response) -> T {
    serde_json::from_value(response.outcome.unwrap()).unwrap()
}

fn assert_error(response: Response, code: &str) {
    assert_eq!(response.outcome.unwrap_err().code.0, code);
}

fn delivery(mode: DeliveryMode) -> Value {
    match mode {
        DeliveryMode::Complete => {
            json!({"mode":"complete","format":"audio/wav;codec=pcm_s16le"})
        }
        DeliveryMode::Incremental => {
            json!({"mode":"incremental","format":"audio/pcm;codec=pcm_s16le"})
        }
    }
}

#[tokio::test]
async fn complete_delivery_is_reusable_and_bounded() {
    let mut host = Harness::spawn().await;
    let hello = host.hello("runtime").await;
    assert_eq!(hello.provider.slug, "fake");
    assert!(
        hello
            .capabilities
            .iter()
            .any(|item| item == Capability::SYNTHESIS_CANCEL)
    );
    host.initialize(DeliveryMode::Complete, json!({}), 1_048_576)
        .await;
    assert!(host.synthesize("one").await.unwrap().is_done());
    assert!(host.synthesize("two").await.unwrap().is_done());
    host.send(Request::new("health", "runtime.health", json!({})).unwrap())
        .await;
    assert_eq!(
        host.response("health").await.outcome.unwrap(),
        json!({"status":"ready"})
    );
    host.shutdown().await;

    let mut bounded = Harness::spawn().await;
    bounded.hello("runtime").await;
    bounded
        .initialize(DeliveryMode::Complete, json!({}), 50)
        .await;
    bounded
        .send(
            Request::new(
                "large",
                "synthesis.start",
                json!({"text":"hello","audio_delivery":delivery(DeliveryMode::Complete)}),
            )
            .unwrap(),
        )
        .await;
    assert_error(bounded.response("large").await, ErrorCode::OUTPUT_TOO_LARGE);
    bounded.shutdown().await;
}

#[tokio::test]
async fn active_provider_reports_busy_and_cancels_promptly() {
    let mut host = Harness::spawn().await;
    host.hello("runtime").await;
    host.initialize(
        DeliveryMode::Incremental,
        json!({"start_delay_ms":1000,"frames":20}),
        1_048_576,
    )
    .await;
    host.send(
        Request::new(
            "speech",
            "synthesis.start",
            json!({"text":"long","audio_delivery":delivery(DeliveryMode::Incremental)}),
        )
        .unwrap(),
    )
    .await;
    host.send(Request::new("health", "runtime.health", json!({})).unwrap())
        .await;
    assert_error(host.response("health").await, ErrorCode::BUSY);
    host.send(Request::new("cancel", "synthesis.cancel", json!({"request_id":"speech"})).unwrap())
        .await;
    assert_eq!(
        host.response("cancel").await.outcome.unwrap(),
        json!({"accepted":true})
    );
    assert_error(host.response("speech").await, ErrorCode::CANCELLED);
    host.send(Request::new("health2", "runtime.health", json!({})).unwrap())
        .await;
    assert_eq!(
        host.response("health2").await.outcome.unwrap(),
        json!({"status":"ready"})
    );
    host.shutdown().await;
}

#[tokio::test]
async fn shutdown_cancels_active_request_before_acknowledgement() {
    let mut host = Harness::spawn().await;
    host.hello("runtime").await;
    host.initialize(
        DeliveryMode::Incremental,
        json!({"start_delay_ms":1000}),
        1_048_576,
    )
    .await;
    host.send(
        Request::new(
            "speech",
            "synthesis.start",
            json!({"text":"long","audio_delivery":delivery(DeliveryMode::Incremental)}),
        )
        .unwrap(),
    )
    .await;
    host.send(Request::new("stop", "session.shutdown", json!({})).unwrap())
        .await;
    assert_error(host.response("speech").await, ErrorCode::CANCELLED);
    assert_eq!(
        host.response("stop").await.outcome.unwrap(),
        json!({"accepted":true})
    );
    drop(host.input);
    assert!(
        tokio::time::timeout(Duration::from_secs(2), host.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn shutdown_cancels_management_work_and_busy_is_prompt() {
    let mut host = Harness::spawn().await;
    host.hello("management").await;
    host.initialize_management(json!({"management_delay_ms":1000}))
        .await;
    host.send(
        Request::new(
            "plan",
            "prepare.plan",
            json!({"refresh":false,"allow_network":false}),
        )
        .unwrap(),
    )
    .await;
    let plan = host.response("plan").await.outcome.unwrap();
    host.send(
        Request::new(
            "apply",
            "prepare.apply",
            json!({"plan_id":plan["plan_id"],"accepted_licenses":[],"operation_id":"op"}),
        )
        .unwrap(),
    )
    .await;
    host.send(Request::new("validate", "provider.validate", json!({})).unwrap())
        .await;
    assert_error(host.response("validate").await, ErrorCode::BUSY);
    host.send(Request::new("stop", "session.shutdown", json!({})).unwrap())
        .await;
    assert_error(host.response("apply").await, ErrorCode::CANCELLED);
    assert_eq!(
        host.response("stop").await.outcome.unwrap(),
        json!({"accepted":true})
    );
    drop(host.input);
    assert!(
        tokio::time::timeout(Duration::from_secs(2), host.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    assert!(!host.temporary.path().join("data").join("active").exists());
}

#[tokio::test]
async fn incremental_partial_failure_is_visible_and_not_retryable() {
    let mut host = Harness::spawn().await;
    host.hello("runtime").await;
    host.initialize(
        DeliveryMode::Incremental,
        json!({"frames":4,"fail_after_frames":2}),
        1_048_576,
    )
    .await;
    host.send(
        Request::new(
            "speech",
            "synthesis.start",
            json!({"text":"partial","audio_delivery":delivery(DeliveryMode::Incremental)}),
        )
        .unwrap(),
    )
    .await;
    let mut tracker = SynthesisTracker::new("speech", 1_048_576);
    let begin = host.next().await;
    tracker
        .accept_event(&Event::parse(&begin.payload).unwrap())
        .unwrap();
    tracker.accept_audio(&host.next().await).unwrap();
    let terminal = Response::parse(&host.next().await.payload).unwrap();
    assert!(matches!(
        tracker.accept_response(&terminal),
        Err(HostError::Provider(code, _)) if code == ErrorCode::SYNTHESIS_FAILED
    ));
    assert!(tracker.has_partial_audio());
    host.shutdown().await;
}

#[tokio::test]
async fn inspect_options_and_session_errors_are_strict() {
    let mut inspect = Harness::spawn().await;
    inspect.hello("inspect").await;
    inspect
        .send(Request::new("init", "session.initialize", json!({})).unwrap())
        .await;
    assert_error(inspect.response("init").await, ErrorCode::WRONG_SESSION);
    inspect
        .send(Request::new("unknown", "future.unknown", json!({})).unwrap())
        .await;
    assert_error(
        inspect.response("unknown").await,
        ErrorCode::METHOD_NOT_SUPPORTED,
    );
    inspect.shutdown().await;

    let mut runtime = Harness::spawn().await;
    runtime.hello("runtime").await;
    let data_dir = runtime.temporary.path().join("data");
    let cache_dir = runtime.temporary.path().join("cache");
    runtime
        .send(
            Request::new(
                "bad-init",
                "session.initialize",
                json!({
                    "data_dir":data_dir,"cache_dir":cache_dir,"provider_options":{"unknown":true},
                    "limits":{"max_text_code_points":100,"max_audio_bytes":1000,"synthesis_timeout_ms":1000},
                    "accepted_audio_deliveries":[{"mode":"complete","format":"audio/wav;codec=pcm_s16le"}]
                }),
            )
            .unwrap(),
        )
        .await;
    assert_error(
        runtime.response("bad-init").await,
        ErrorCode::INVALID_PROVIDER_OPTIONS,
    );
    runtime.shutdown().await;
}

#[tokio::test]
async fn hello_rejects_identity_and_schema_profile_mismatches() {
    let mut host = Harness::spawn().await;
    host.send(
        Request::new(
            "wrong-provider",
            "protocol.hello",
            json!({
                "protocol":"utterpipe.tts","versions":[1],"expected_provider":"not-fake",
                "session":"runtime","utterance_schema_profiles":["utterpipe.utterance-options/1"],
                "host":{"name":"tests","version":"1.0.0"}
            }),
        )
        .unwrap(),
    )
    .await;
    assert_error(
        host.response("wrong-provider").await,
        ErrorCode::PROVIDER_MISMATCH,
    );
    host.send(
        Request::new(
            "wrong-profile",
            "protocol.hello",
            json!({
                "protocol":"utterpipe.tts","versions":[1],"expected_provider":"fake",
                "session":"runtime","utterance_schema_profiles":["future/profile"],
                "host":{"name":"tests","version":"1.0.0"}
            }),
        )
        .unwrap(),
    )
    .await;
    assert_error(
        host.response("wrong-profile").await,
        ErrorCode::UNSUPPORTED_SCHEMA_PROFILE,
    );
    host.hello("inspect").await;
    host.shutdown().await;
}

#[tokio::test]
async fn runtime_negotiates_exact_pairs_in_host_preference_order() {
    let mut host = Harness::spawn().await;
    host.hello("runtime").await;
    let data_dir = host.temporary.path().join("data");
    let cache_dir = host.temporary.path().join("cache");
    host.send(
        Request::new(
            "cartesian",
            "session.initialize",
            json!({
                "data_dir":data_dir,"cache_dir":cache_dir,"provider_options":{},
                "limits":{"max_text_code_points":100,"max_audio_bytes":1048576,"synthesis_timeout_ms":3000},
                "accepted_audio_deliveries":[
                    {"mode":"complete","format":"audio/pcm;codec=pcm_s16le"}
                ]
            }),
        )
        .unwrap(),
    )
    .await;
    assert_error(host.response("cartesian").await, ErrorCode::INVALID_MESSAGE);
    host.send(
        Request::new(
            "preferred",
            "session.initialize",
            json!({
                "data_dir":data_dir,"cache_dir":cache_dir,"provider_options":{},
                "limits":{"max_text_code_points":100,"max_audio_bytes":1048576,"synthesis_timeout_ms":3000},
                "accepted_audio_deliveries":[
                    {"mode":"incremental","format":"audio/pcm;codec=pcm_s16le"},
                    {"mode":"complete","format":"audio/wav;codec=pcm_s16le"}
                ]
            }),
        )
        .unwrap(),
    )
    .await;
    let initialized: RuntimeInitializeResult = success(host.response("preferred").await);
    assert_eq!(
        initialized.audio_deliveries,
        vec![
            AudioDelivery {
                mode: DeliveryMode::Incremental,
                format: "audio/pcm;codec=pcm_s16le".into(),
            },
            AudioDelivery {
                mode: DeliveryMode::Complete,
                format: "audio/wav;codec=pcm_s16le".into(),
            }
        ]
    );
    host.shutdown().await;
}

#[tokio::test]
async fn every_synthesis_selects_one_initialized_delivery_without_substitution() {
    let mut host = Harness::spawn().await;
    host.hello("runtime").await;
    let data_dir = host.temporary.path().join("data");
    let cache_dir = host.temporary.path().join("cache");
    host.send(
        Request::new(
            "init",
            "session.initialize",
            json!({
                "data_dir":data_dir,"cache_dir":cache_dir,"provider_options":{},
                "limits":{"max_text_code_points":100,"max_audio_bytes":1048576,"synthesis_timeout_ms":3000},
                "accepted_audio_deliveries":[
                    delivery(DeliveryMode::Incremental),
                    delivery(DeliveryMode::Complete)
                ]
            }),
        )
        .unwrap(),
    )
    .await;
    let initialized: RuntimeInitializeResult = success(host.response("init").await);
    assert_eq!(initialized.audio_deliveries.len(), 2);

    host.send(Request::new("missing", "synthesis.start", json!({"text":"hello"})).unwrap())
        .await;
    assert_error(host.response("missing").await, ErrorCode::INVALID_MESSAGE);

    host.send(
        Request::new(
            "unsupported",
            "synthesis.start",
            json!({
                "text":"hello",
                "audio_delivery":{"mode":"complete","format":"audio/ogg;codecs=opus"}
            }),
        )
        .unwrap(),
    )
    .await;
    assert_error(
        host.response("unsupported").await,
        ErrorCode::UNSUPPORTED_AUDIO_DELIVERY,
    );

    for (id, selected) in [
        ("complete", DeliveryMode::Complete),
        ("incremental", DeliveryMode::Incremental),
    ] {
        host.delivery = Some(AudioDelivery {
            mode: selected,
            format: match selected {
                DeliveryMode::Complete => "audio/wav;codec=pcm_s16le",
                DeliveryMode::Incremental => "audio/pcm;codec=pcm_s16le",
            }
            .into(),
        });
        assert!(host.synthesize(id).await.unwrap().is_done());
    }
    host.shutdown().await;
}

#[tokio::test]
async fn utterance_options_are_validated_and_do_not_persist() {
    let mut host = Harness::spawn().await;
    host.hello("runtime").await;
    host.initialize(DeliveryMode::Complete, json!({}), 1_048_576)
        .await;
    host.send(
        Request::new(
            "invalid-tone",
            "synthesis.start",
            json!({"text":"hello","audio_delivery":delivery(DeliveryMode::Complete),"utterance_options":{"tone":"unknown"}}),
        )
        .unwrap(),
    )
    .await;
    assert_error(
        host.response("invalid-tone").await,
        ErrorCode::INVALID_UTTERANCE_OPTIONS,
    );

    async fn audio(host: &mut Harness, id: &str, options: Value) -> Vec<u8> {
        host.send(
            Request::new(
                id,
                "synthesis.start",
                json!({"text":"hello","audio_delivery":delivery(DeliveryMode::Complete),"utterance_options":options}),
            )
            .unwrap(),
        )
        .await;
        assert!(host.response(id).await.outcome.is_ok());
        let frame = host.next().await;
        assert_eq!(frame.kind, FrameKind::Audio);
        frame.payload
    }

    let bright = audio(&mut host, "bright", json!({"tone":"bright"})).await;
    let omitted = audio(&mut host, "omitted", json!({})).await;
    assert_ne!(bright, omitted);
    host.shutdown().await;
}

#[tokio::test]
async fn management_catalog_plan_apply_and_remove_have_exact_wrappers() {
    let mut host = Harness::spawn().await;
    host.hello("management").await;
    host.initialize_management(json!({})).await;
    host.send(
        Request::new(
            "voices",
            "catalog.items",
            json!({"catalog_id":"voices","scope":"all","refresh":false,"limit":100}),
        )
        .unwrap(),
    )
    .await;
    let voices: CatalogItemsResult = success(host.response("voices").await);
    assert_eq!(voices.items[0].id, "neutral");
    assert_eq!(voices.items[1].utterance_options_patch["tone"], "bright");
    host.send(
        Request::new(
            "plan",
            "prepare.plan",
            json!({"refresh":false,"allow_network":false}),
        )
        .unwrap(),
    )
    .await;
    let plan = host.response("plan").await.outcome.unwrap();
    let plan_id = plan["plan_id"].as_str().unwrap();
    host.send(
        Request::new(
            "apply",
            "prepare.apply",
            json!({"plan_id":plan_id,"accepted_licenses":[],"operation_id":"op-1"}),
        )
        .unwrap(),
    )
    .await;
    assert_eq!(
        host.response("apply").await.outcome.unwrap()["status"],
        "ready"
    );
    host.send(
        Request::new(
            "remove-plan",
            "remove.plan",
            json!({"artifacts":["model:fake","voice:default"],"purge":false}),
        )
        .unwrap(),
    )
    .await;
    let plan = host.response("remove-plan").await.outcome.unwrap();
    let plan_id = plan["plan_id"].as_str().unwrap();
    host.send(
        Request::new(
            "remove",
            "remove.apply",
            json!({"plan_id":plan_id,"operation_id":"op-2"}),
        )
        .unwrap(),
    )
    .await;
    let removed: RemoveResult = success(host.response("remove").await);
    assert_eq!(removed.removed.len(), 2);
    host.shutdown().await;
}

#[tokio::test]
async fn malformed_duplicate_json_and_host_eof_end_the_process() {
    let mut host = Harness::spawn().await;
    let duplicate = Frame::control(
        br#"{"kind":"request","id":"x","method":"protocol.hello","params":{},"params":{}}"#
            .to_vec(),
    );
    write_frame(&mut host.input, &duplicate, Limits::default())
        .await
        .unwrap();
    drop(host.input);
    assert!(
        tokio::time::timeout(Duration::from_secs(2), host.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );

    let mut active = Harness::spawn().await;
    active.hello("runtime").await;
    active
        .initialize(
            DeliveryMode::Incremental,
            json!({"start_delay_ms":1000}),
            1_048_576,
        )
        .await;
    active
        .send(
            Request::new(
                "speech",
                "synthesis.start",
                json!({"text":"long","audio_delivery":delivery(DeliveryMode::Incremental)}),
            )
            .unwrap(),
        )
        .await;
    drop(active.input);
    assert!(
        tokio::time::timeout(Duration::from_secs(2), active.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[test]
fn conformance_runner_passes_both_fake_delivery_modes() {
    let output = std::process::Command::new(CONFORMANCE)
        .arg("--provider")
        .arg(FAKE)
        .arg("--expected-provider")
        .arg("fake")
        .arg("--delivery")
        .arg("both")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("PASS complete delivery"));
    assert!(stdout.contains("PASS incremental delivery"));
}

#[test]
fn separate_processes_share_leases_and_mutation_locks() {
    let temporary = tempfile::tempdir().unwrap();
    let data = temporary.path().join("data");
    assert!(
        store_command(&["install", "--data-dir", path(&data), "--version", "v1"])
            .status
            .success()
    );

    let lease_ready = temporary.path().join("lease-ready");
    let mut lease = std::process::Command::new(FAKE)
        .args(["store", "hold-lease", "--data-dir"])
        .arg(&data)
        .arg("--ready-file")
        .arg(&lease_ready)
        .args(["--milliseconds", "400"])
        .spawn()
        .unwrap();
    wait_for_file(&lease_ready);
    let blocked = store_command(&["remove", "--data-dir", path(&data)]);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("busy"));
    assert!(lease.wait().unwrap().success());
    assert!(
        store_command(&["remove", "--data-dir", path(&data)])
            .status
            .success()
    );

    let mutation_ready = temporary.path().join("mutation-ready");
    let mut mutation = std::process::Command::new(FAKE)
        .args(["store", "hold-mutation", "--data-dir"])
        .arg(&data)
        .arg("--ready-file")
        .arg(&mutation_ready)
        .args(["--milliseconds", "400"])
        .spawn()
        .unwrap();
    wait_for_file(&mutation_ready);
    let blocked = store_command(&["install", "--data-dir", path(&data), "--version", "v2"]);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("busy"));
    assert!(mutation.wait().unwrap().success());

    assert!(
        store_command(&["install", "--data-dir", path(&data), "--version", "v3"])
            .status
            .success()
    );
    let crash_ready = temporary.path().join("crash-ready");
    let mut crashed_runtime = std::process::Command::new(FAKE)
        .args(["store", "hold-lease", "--data-dir"])
        .arg(&data)
        .arg("--ready-file")
        .arg(&crash_ready)
        .args(["--milliseconds", "5000"])
        .spawn()
        .unwrap();
    wait_for_file(&crash_ready);
    crashed_runtime.kill().unwrap();
    let _ = crashed_runtime.wait().unwrap();
    assert!(
        store_command(&["remove", "--data-dir", path(&data)])
            .status
            .success()
    );
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn store_command(arguments: &[&str]) -> std::process::Output {
    std::process::Command::new(FAKE)
        .arg("store")
        .args(arguments)
        .output()
        .unwrap()
}

fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !path.exists() {
        assert!(Instant::now() < deadline, "helper did not become ready");
        std::thread::sleep(Duration::from_millis(10));
    }
}
