//! The v2 conformance checks pass the fake and catch providers that break
//! the stream rules (a proxy breaks the fake's output on purpose).

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{DuplexStream, duplex};
use utterpipe::framing as utp1;
use utterpipe::message::{DeliveryMode, Response};
use utterpipe::v2::conformance::{self, Config, LONG_TEXT, SHORT_TEXT};
use utterpipe::v2::fake;
use utterpipe::v2::framing::{self as utp2, Ending, Frame, FrameKind};

fn config(delivery: DeliveryMode, options: Value) -> Config {
    Config {
        expected_provider: "fake".into(),
        provider_options: options,
        data_dir: "/tmp/utterpipe-v2-conformance-data".into(),
        cache_dir: "/tmp/utterpipe-v2-conformance-cache".into(),
        delivery,
        timeout: Duration::from_secs(2),
        slots: None,
        text: SHORT_TEXT.into(),
        long_text: LONG_TEXT.into(),
    }
}

/// Outputs larger than the 64 KiB window, so busy and cancel are exercised.
fn large() -> Value {
    json!({"frames":40,"samples_per_frame":2400,"chunk_delay_ms":2})
}

/// Starts the fake behind a proxy that passes each provider frame through
/// `mutate`. Returns (what the host reads, what the host writes).
fn proxied(
    mut mutate: impl FnMut(Frame) -> Vec<Frame> + Send + 'static,
) -> (DuplexStream, DuplexStream) {
    let (host_out, provider_in) = duplex(1 << 20);
    let (provider_out, mut proxy_in) = duplex(1 << 20);
    let (mut proxy_out, host_in) = duplex(1 << 20);
    tokio::spawn(async move {
        let _ = fake::run(provider_in, provider_out).await;
    });
    tokio::spawn(async move {
        // The hello answer is UTP1 and passes unchanged.
        let limits = utp1::Limits::default();
        let Ok(Some(hello)) = utp1::read_frame(&mut proxy_in, limits).await else {
            return;
        };
        utp1::write_frame(&mut proxy_out, &hello, limits)
            .await
            .unwrap();
        while let Ok(Some(frame)) = utp2::read_frame(&mut proxy_in).await {
            for frame in mutate(frame) {
                if utp2::write_frame(&mut proxy_out, &frame).await.is_err() {
                    return;
                }
            }
        }
    });
    (host_in, host_out)
}

async fn check(
    mutate: impl FnMut(Frame) -> Vec<Frame> + Send + 'static,
) -> Result<Vec<String>, String> {
    let (reader, writer) = proxied(mutate);
    conformance::run(reader, writer, &config(DeliveryMode::Incremental, large()))
        .await
        .map_err(|error| error.to_string())
}

#[tokio::test]
async fn the_fake_passes_every_check_in_both_modes() {
    for mode in [DeliveryMode::Complete, DeliveryMode::Incremental] {
        let (reader, writer) = proxied(|frame| vec![frame]);
        let report = conformance::run(reader, writer, &config(mode, large()))
            .await
            .unwrap();
        assert!(
            report.iter().all(|line| line.starts_with("PASS")),
            "{report:?}"
        );
        assert_eq!(report.len(), 6, "{report:?}");
    }
}

#[tokio::test]
async fn small_outputs_skip_rather_than_pass_busy() {
    // Default fake output (1,920 bytes) fits the window, so every synthesis
    // can finish without credit; one slot makes that certain.
    let (reader, writer) = proxied(|frame| vec![frame]);
    let mut config = config(
        DeliveryMode::Incremental,
        json!({"chunk_delay_ms":0,"start_delay_ms":0}),
    );
    config.slots = Some(1);
    let report = conformance::run(reader, writer, &config).await.unwrap();
    let busy = report.iter().find(|line| line.contains("busy")).unwrap();
    let cancel = report.iter().find(|line| line.contains("cancel")).unwrap();
    // One small synthesis may or may not finish before the extra request
    // arrives; either way nothing is claimed that wasn't observed.
    assert!(
        busy.starts_with("PASS busy beyond") || busy.starts_with("SKIP busy"),
        "{busy}"
    );
    assert!(cancel.starts_with("SKIP cancel"), "{report:?}");
}

#[tokio::test]
async fn a_result_naming_the_wrong_stream_fails() {
    let error = check(|mut frame| {
        if frame.kind == FrameKind::Control
            && let Ok(mut response) = Response::parse(&frame.payload)
            && let Ok(result) = &mut response.outcome
            && let Some(stream) = result["audio"]["stream"].as_u64()
        {
            result["audio"]["stream"] = json!(stream + 2);
            frame = Frame::control(response.to_frame().unwrap().payload);
        }
        vec![frame]
    })
    .await
    .unwrap_err();
    assert!(error.contains("not the one it opened"), "{error}");
}

#[tokio::test]
async fn a_response_before_its_stream_ends_fails() {
    let error = check(|mut frame| {
        if frame.ending == Ending::End {
            frame.ending = Ending::Open;
            if frame.payload.is_empty() {
                return vec![];
            }
        }
        vec![frame]
    })
    .await
    .unwrap_err();
    assert!(error.contains("open"), "{error}");
}

#[tokio::test]
async fn abort_after_the_cancel_response_fails() {
    let mut held: Option<Frame> = None;
    let error = check(move |frame| {
        if frame.ending == Ending::Abort {
            held = Some(frame);
            return vec![];
        }
        let mut out = vec![frame];
        if out[0].kind == FrameKind::Control
            && let Some(abort) = held.take()
        {
            out.push(abort);
        }
        out
    })
    .await
    .unwrap_err();
    assert!(error.contains("ABORT must precede"), "{error}");
}

#[tokio::test]
async fn ignoring_credit_fails() {
    // Every data frame twice: once the host stops granting (the busy check),
    // the copies overrun the window.
    let error = check(|frame| {
        if frame.kind == FrameKind::Data && frame.ending == Ending::Open {
            vec![frame.clone(), frame]
        } else {
            vec![frame]
        }
    })
    .await
    .unwrap_err();
    assert!(
        error.contains("credit") || error.contains("exceed"),
        "{error}"
    );
}
