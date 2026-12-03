//! The v2 fake provider against a strict in-memory test host (SPEC-V2).

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{DuplexStream, duplex};
use utterpipe::framing as utp1;
use utterpipe::message::{Event, Request, Response};
use utterpipe::v2::fake;
use utterpipe::v2::framing::{self as utp2, Frame, FrameKind};
use utterpipe::v2::message::{
    EVENT_STREAM_CREDIT, EVENT_STREAM_OPEN, StreamCreditParams, StreamOpenParams,
};
use utterpipe::v2::stream::{Delivery, Inbound, Side};

/// What the host saw, in order.
#[derive(Debug)]
enum Seen {
    Response(Response),
    Open(StreamOpenParams),
    Event(Event),
    Data(Delivery),
}

struct Host {
    to_provider: DuplexStream,
    from_provider: DuplexStream,
    inbound: Option<Inbound>,
    next_id: u32,
}

impl Host {
    fn start() -> Self {
        let (to_provider, provider_in) = duplex(1 << 20);
        let (provider_out, from_provider) = duplex(1 << 20);
        tokio::spawn(async move {
            fake::run(provider_in, provider_out).await.unwrap();
        });
        Self {
            to_provider,
            from_provider,
            inbound: None,
            next_id: 0,
        }
    }

    /// The opening hello, in UTP1 both ways.
    async fn hello(&mut self, session: &str, versions: &[u32], extensions: Value) -> Response {
        let request = Request::new(
            "hello",
            "protocol.hello",
            json!({
                "protocol":"utterpipe.tts","versions":versions,"expected_provider":"fake",
                "session":session,"utterance_schema_profiles":["utterpipe.utterance-options/1"],
                "host":{"name":"test","version":"1"},"extensions":extensions
            }),
        )
        .unwrap();
        utp1::write_frame(
            &mut self.to_provider,
            &request.to_frame().unwrap(),
            utp1::Limits::default(),
        )
        .await
        .unwrap();
        let frame = utp1::read_frame(&mut self.from_provider, utp1::Limits::default())
            .await
            .unwrap()
            .unwrap();
        Response::parse(&frame.payload).unwrap()
    }

    async fn send(&mut self, frame: Frame) {
        utp2::write_frame(&mut self.to_provider, &frame)
            .await
            .unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> String {
        self.next_id += 1;
        let id = format!("r{}", self.next_id);
        let request = Request::new(&id, method, params).unwrap();
        self.send(Frame::control(request.to_frame().unwrap().payload))
            .await;
        id
    }

    async fn credit(&mut self, stream: u32, bytes: u32) {
        let params = self
            .inbound
            .as_mut()
            .unwrap()
            .grant(stream, bytes)
            .unwrap()
            .expect("stream is open");
        let event = Event::new(EVENT_STREAM_CREDIT, params).unwrap();
        self.send(Frame::control(event.to_frame().unwrap().payload))
            .await;
    }

    /// The next frame, checked against every stream rule.
    async fn next(&mut self) -> Seen {
        let frame = tokio::time::timeout(
            Duration::from_secs(5),
            utp2::read_frame(&mut self.from_provider),
        )
        .await
        .expect("provider answered in time")
        .unwrap()
        .expect("provider kept the session open");
        let inbound = self.inbound.as_mut().expect("initialized");
        if frame.kind == FrameKind::Data {
            return Seen::Data(inbound.accept(frame).expect("valid stream frame"));
        }
        let payload = &frame.payload;
        if let Ok(response) = Response::parse(payload) {
            inbound
                .request_ended(&response.id)
                .expect("terminal response after its streams end");
            return Seen::Response(response);
        }
        let event = Event::parse(payload).unwrap();
        if event.event == EVENT_STREAM_OPEN {
            let params: StreamOpenParams =
                serde_json::from_value(Value::Object(event.params)).unwrap();
            inbound.open(&params).expect("valid stream.open");
            return Seen::Open(params);
        }
        Seen::Event(event)
    }

    /// True when the provider sends nothing for `ms` milliseconds.
    async fn quiet(&mut self, ms: u64) -> bool {
        let mut header = [0_u8; 1];
        tokio::time::timeout(
            Duration::from_millis(ms),
            tokio::io::AsyncReadExt::read(&mut self.from_provider, &mut header),
        )
        .await
        .is_err()
    }

    async fn response(&mut self) -> Response {
        match self.next().await {
            Seen::Response(response) => response,
            other => panic!("expected a response, got {other:?}"),
        }
    }

    async fn runtime(&mut self, options: Value, slots: Value, window: u32) -> Response {
        let hello = self.hello("runtime", &[2, 1], json!([])).await;
        assert!(hello.outcome.is_ok(), "{hello:?}");
        self.inbound = Some(Inbound::new(Side::Provider, window));
        self.request(
            "session.initialize",
            json!({
                "data_dir":"/tmp/utterpipe-v2-data","cache_dir":"/tmp/utterpipe-v2-cache",
                "provider_options":options,
                "limits":{"max_text_code_points":500,"max_audio_bytes":16_777_216,"synthesis_timeout_ms":10_000},
                "accepted_audio_deliveries":[
                    {"mode":"incremental","format":"audio/pcm;codec=pcm_s16le"},
                    {"mode":"complete","format":"audio/wav;codec=pcm_s16le"}
                ],
                "slots":slots,"initial_stream_window_bytes":window
            }),
        )
        .await;
        self.response().await
    }

    async fn synthesize(&mut self, mode: &str, text: &str) -> String {
        let format = if mode == "complete" {
            "audio/wav;codec=pcm_s16le"
        } else {
            "audio/pcm;codec=pcm_s16le"
        };
        self.request(
            "synthesis.start",
            json!({"text":text,"audio_delivery":{"mode":mode,"format":format}}),
        )
        .await
    }
}

fn error_code(response: &Response) -> &str {
    &response.outcome.as_ref().unwrap_err().code.0
}

#[tokio::test]
async fn hello_selects_v2_and_negotiates_extensions() {
    let mut host = Host::start();
    let hello = host
        .hello(
            "runtime",
            &[2, 1],
            json!([{"name":"x-utterpipe.echo","versions":[1]},{"name":"utterpipe.upload","versions":[1]}]),
        )
        .await;
    let result = hello.outcome.unwrap();
    assert_eq!(result["version"], 2);
    assert_eq!(result["framing"], "UTP2");
    assert_eq!(
        result["extensions"],
        json!([{"name":"x-utterpipe.echo","version":1}])
    );
    assert_eq!(result["max_slots"]["synthesis"], fake::MAX_SYNTHESIS_SLOTS);

    let mut host = Host::start();
    let hello = host.hello("runtime", &[1], json!([])).await;
    assert_eq!(error_code(&hello), "unsupported_protocol");

    let mut host = Host::start();
    let hello = host
        .hello(
            "runtime",
            &[2],
            json!([{"name":"utterpipe.upload","versions":[1],"required":true}]),
        )
        .await;
    assert_eq!(error_code(&hello), "unsupported_extension");
}

#[tokio::test]
async fn initialization_grants_slots_between_one_and_the_request() {
    let mut host = Host::start();
    let init = host
        .runtime(json!({}), json!({"synthesis":8}), 65_536)
        .await;
    assert_eq!(init.outcome.unwrap()["slots"], json!({"synthesis":4}));

    let mut host = Host::start();
    let init = host
        .runtime(json!({"max_slots":2}), json!({"synthesis":3}), 65_536)
        .await;
    assert_eq!(init.outcome.unwrap()["slots"], json!({"synthesis":2}));

    let mut host = Host::start();
    let init = host.runtime(json!({}), json!({}), 65_536).await;
    assert_eq!(init.outcome.unwrap()["slots"], json!({"synthesis":1}));

    let mut host = Host::start();
    let init = host
        .runtime(json!({}), json!({"management":1}), 65_536)
        .await;
    assert_eq!(error_code(&init), "invalid_message");

    let mut host = Host::start();
    let init = host.runtime(json!({}), json!({}), 1_024).await;
    assert_eq!(error_code(&init), "invalid_message");
}

#[tokio::test]
async fn syntheses_run_concurrently_on_interleaved_streams() {
    let mut host = Host::start();
    host.runtime(
        json!({"frames":6,"chunk_delay_ms":20}),
        json!({"synthesis":2}),
        262_144,
    )
    .await;
    let first = host.synthesize("incremental", "one").await;
    let second = host.synthesize("incremental", "two").await;
    let third = host.synthesize("incremental", "three").await;

    let mut streams = Vec::new();
    let mut data_before_first_end = std::collections::BTreeSet::new();
    let mut ended = Vec::new();
    let mut busy = None;
    let mut done = Vec::new();
    while done.len() < 2 || busy.is_none() {
        match host.next().await {
            Seen::Open(open) => streams.push((open.request_id, open.stream)),
            Seen::Data(Delivery::Data { stream, .. }) if ended.is_empty() => {
                data_before_first_end.insert(stream);
            }
            Seen::Data(Delivery::Ended { stream, .. }) => ended.push(stream),
            Seen::Data(_) => {}
            Seen::Response(response) if response.id == third => busy = Some(response),
            Seen::Response(response) => {
                let stream = response.outcome.as_ref().unwrap()["audio"]["stream"]
                    .as_u64()
                    .unwrap() as u32;
                assert!(ended.contains(&stream), "terminal response after END");
                done.push(response.id);
            }
            Seen::Event(event) => panic!("unexpected event {event:?}"),
        }
    }
    assert_eq!(
        error_code(busy.as_ref().unwrap()),
        "busy",
        "two slots, three requests"
    );
    streams.sort();
    assert_eq!(streams, [(first, 1), (second, 3)]);
    assert_eq!(
        data_before_first_end.len(),
        2,
        "both streams carried audio before either ended"
    );

    // A freed slot takes the next request.
    let fourth = host.synthesize("complete", "four").await;
    loop {
        if let Seen::Response(response) = host.next().await {
            assert_eq!(response.id, fourth);
            assert_eq!(response.outcome.unwrap(), json!({"audio":{"stream":5}}));
            break;
        }
    }
}

#[tokio::test]
async fn credit_stalls_only_its_own_stream() {
    let mut host = Host::start();
    // 40 frames of 4,800 bytes: a 192,044-byte WAV, three times the window.
    host.runtime(
        json!({"frames":40,"samples_per_frame":2400,"chunk_delay_ms":0}),
        json!({"synthesis":2}),
        65_536,
    )
    .await;
    let big = host.synthesize("complete", "big").await;
    let small = host.synthesize("incremental", "small").await;

    let mut big_stream = None;
    let mut big_bytes = 0;
    let mut small_done = false;
    while !small_done || big_bytes < 65_536 {
        match host.next().await {
            Seen::Open(open) if open.request_id == big => {
                assert_eq!(open.content.byte_length, Some(192_044));
                big_stream = Some(open.stream);
            }
            Seen::Data(Delivery::Data { stream, bytes }) if Some(stream) == big_stream => {
                big_bytes += bytes.len();
            }
            // The small stream is read and topped up, as a host does.
            Seen::Data(Delivery::Data { stream, bytes }) => {
                host.credit(stream, bytes.len() as u32).await;
            }
            Seen::Response(response) => {
                assert_eq!(response.id, small);
                small_done = true;
            }
            _ => {}
        }
    }
    // The big stream sent exactly its window and waits; the small one
    // finished meanwhile.
    assert_eq!(big_bytes, 65_536);
    assert!(host.quiet(100).await, "nothing more without credit");
    let stream = big_stream.unwrap();
    assert_eq!(host.inbound.as_ref().unwrap().credit(stream), Some(0));

    host.credit(stream, 16_777_216).await;
    loop {
        match host.next().await {
            Seen::Data(Delivery::Data { bytes, .. }) => big_bytes += bytes.len(),
            Seen::Data(Delivery::Ended { bytes, .. }) => big_bytes += bytes.len(),
            Seen::Response(response) => {
                assert_eq!(response.id, big);
                assert!(response.outcome.is_ok());
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(big_bytes, 192_044);
}

#[tokio::test]
async fn cancelling_one_request_aborts_only_its_stream() {
    let mut host = Host::start();
    host.runtime(
        json!({"frames":20,"chunk_delay_ms":20}),
        json!({"synthesis":2}),
        262_144,
    )
    .await;
    let kept = host.synthesize("incremental", "kept").await;
    let dropped = host.synthesize("incremental", "dropped").await;
    let mut dropped_stream = None;
    while dropped_stream.is_none() {
        if let Seen::Open(open) = host.next().await
            && open.request_id == dropped
        {
            dropped_stream = Some(open.stream);
        }
    }
    let cancel = host
        .request("synthesis.cancel", json!({"request_id":dropped}))
        .await;

    // ABORT, then the cancel response, then `cancelled` (SPEC-V2 §11).
    let mut order = Vec::new();
    while order.len() < 4 {
        match host.next().await {
            Seen::Data(Delivery::Aborted { stream }) => {
                assert_eq!(Some(stream), dropped_stream);
                order.push("abort");
            }
            // Audio already in flight may precede the ABORT; after it, the
            // host's stream checks reject any data on that stream.
            Seen::Data(Delivery::Data { .. }) => {}
            Seen::Response(response) if response.id == cancel => {
                assert_eq!(response.outcome.unwrap(), json!({"accepted":true}));
                order.push("cancel");
            }
            Seen::Response(response) if response.id == dropped => {
                assert_eq!(error_code(&response), "cancelled");
                order.push("cancelled");
            }
            Seen::Response(response) => {
                assert_eq!(response.id, kept);
                assert!(response.outcome.is_ok(), "the other request finished");
                order.push("kept");
            }
            _ => {}
        }
    }
    let position = |label| order.iter().position(|item| *item == label).unwrap();
    assert!(position("abort") < position("cancel"));
    assert!(position("cancel") < position("cancelled"));
}

#[tokio::test]
async fn failure_after_open_aborts_the_stream() {
    let mut host = Host::start();
    host.runtime(
        json!({"frames":4,"fail_after_frames":3}),
        json!({}),
        262_144,
    )
    .await;
    let id = host.synthesize("incremental", "fails").await;
    let mut aborted = false;
    loop {
        match host.next().await {
            Seen::Data(Delivery::Aborted { .. }) => aborted = true,
            Seen::Response(response) => {
                assert_eq!(response.id, id);
                assert_eq!(error_code(&response), "synthesis_failed");
                break;
            }
            _ => {}
        }
    }
    assert!(aborted, "ABORT before the error response");
}

#[tokio::test]
async fn shutdown_cancels_every_active_request() {
    let mut host = Host::start();
    host.runtime(
        json!({"frames":50,"chunk_delay_ms":50}),
        json!({"synthesis":3}),
        262_144,
    )
    .await;
    let mut ids = Vec::new();
    for text in ["a", "b", "c"] {
        ids.push(host.synthesize("incremental", text).await);
    }
    let mut opened = 0;
    while opened < 3 {
        if let Seen::Open(_) = host.next().await {
            opened += 1;
        }
    }
    let shutdown = host.request("session.shutdown", json!({})).await;
    let mut cancelled = Vec::new();
    let mut aborted = 0;
    loop {
        match host.next().await {
            Seen::Data(Delivery::Aborted { .. }) => aborted += 1,
            Seen::Response(response) if response.id == shutdown => {
                assert_eq!(response.outcome.unwrap(), json!({"accepted":true}));
                break;
            }
            Seen::Response(response) => {
                assert_eq!(error_code(&response), "cancelled");
                cancelled.push(response.id);
            }
            _ => {}
        }
    }
    cancelled.sort();
    ids.sort();
    assert_eq!(cancelled, ids);
    assert_eq!(aborted, 3);
}

#[tokio::test]
async fn management_reads_run_side_by_side() {
    let mut host = Host::start();
    let hello = host.hello("management", &[2], json!([])).await;
    assert!(hello.outcome.is_ok());
    host.inbound = Some(Inbound::new(Side::Provider, 65_536));
    host.request(
        "session.initialize",
        json!({
            "data_dir":"/tmp/utterpipe-v2-data","cache_dir":"/tmp/utterpipe-v2-cache",
            "provider_options":{"management_delay_ms":200},"slots":{"management":2}
        }),
    )
    .await;
    assert_eq!(
        host.response().await.outcome.unwrap()["slots"],
        json!({"management":2})
    );
    let started = std::time::Instant::now();
    let catalog = json!({"catalog_id":"voices","scope":"all","refresh":false,"limit":2});
    host.request("catalog.items", catalog.clone()).await;
    host.request("catalog.items", catalog.clone()).await;
    let busy = host.request("catalog.items", catalog).await;
    assert_eq!(
        error_code(&host.response().await),
        "busy",
        "{busy} over two slots"
    );
    host.response().await.outcome.unwrap();
    host.response().await.outcome.unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(390),
        "two 200 ms reads overlapped: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn provider_side_violations_are_caught_by_the_host_checks() {
    // The host's checks reject what a broken provider could send.
    let mut inbound = Inbound::new(Side::Provider, 65_536);
    assert!(
        inbound.accept(Frame::data(1, vec![1])).is_err(),
        "data before open"
    );
    let credit = StreamCreditParams {
        stream: 1,
        bytes: 1,
    };
    assert_eq!(
        serde_json::to_value(credit).unwrap(),
        json!({"stream":1,"bytes":1})
    );
}

/// The executable speaks v2 over real pipes with `--major 2`.
#[tokio::test]
async fn the_executable_serves_v2_over_stdio() {
    use tokio::process::Command;
    let mut child = Command::new(env!("CARGO_BIN_EXE_utterpipe-fake"))
        .args(["protocol", "--stdio", "--major", "2"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let hello = Request::new(
        "hello",
        "protocol.hello",
        json!({
            "protocol":"utterpipe.tts","versions":[2,1],"expected_provider":"fake",
            "session":"inspect","utterance_schema_profiles":["utterpipe.utterance-options/1"],
            "host":{"name":"test","version":"1"}
        }),
    )
    .unwrap();
    utp1::write_frame(
        &mut stdin,
        &hello.to_frame().unwrap(),
        utp1::Limits::default(),
    )
    .await
    .unwrap();
    let frame = utp1::read_frame(&mut stdout, utp1::Limits::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        Response::parse(&frame.payload).unwrap().outcome.unwrap()["framing"],
        "UTP2"
    );
    // Inspect: only shutdown, in UTP2.
    let shutdown = Request::new("bye", "session.shutdown", json!({})).unwrap();
    utp2::write_frame(
        &mut stdin,
        &Frame::control(shutdown.to_frame().unwrap().payload),
    )
    .await
    .unwrap();
    let frame = utp2::read_frame(&mut stdout).await.unwrap().unwrap();
    assert_eq!(
        Response::parse(&frame.payload).unwrap().outcome.unwrap(),
        json!({"accepted":true})
    );
    assert!(
        utp2::read_frame(&mut stdout).await.unwrap().is_none(),
        "stdout closes"
    );
    assert!(child.wait().await.unwrap().success());
}
