use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32},
    },
    thread,
    time::{Duration, Instant},
};

use rusplay_client::{Credentials, LinkTest, LinkTestOutcome, LinkTestPhase, LinkTestResult};
use rusplay_config::{Config, NetworkConfig};
use rusplay_protocol::ControlMessage;

use super::{Fixture, LOCALHOST, POLL, TestClient, WAIT, fake_factory, feed, host_config, pin};
use crate::{HostError, HostStats, HostStream};

const STEP_MS: u16 = 200;
const GOODPUT_TOLERANCE_PERCENT: u64 = 5;

fn client_config(start_mbps: u32, max_mbps: u32) -> Config {
    Config {
        network: NetworkConfig {
            bind_address: LOCALHOST,
            link_test_step_ms: STEP_MS,
            link_test_start_mbps: start_mbps,
            link_test_max_mbps: max_mbps,
            ..NetworkConfig::default()
        },
        ..Config::default()
    }
}

fn host_capped_at(max_mbps: u32) -> Config {
    let mut config = host_config();

    config.network.link_test_max_mbps = max_mbps;

    config
}

fn finish(stream: HostStream) -> (HostStats, Result<(), HostError>) {
    let deadline = Instant::now() + WAIT;

    while !stream.is_finished() && Instant::now() < deadline {
        thread::sleep(POLL);
    }

    (stream.stats(), stream.wait())
}

fn run_link_test(host: Config, client: Config) -> (LinkTestResult, HostStats) {
    let fixture = Fixture::new(host);
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(3), fake_factory(&bitrate));
    let mut progress = Vec::new();

    let result = LinkTest::new(client)
        .run(
            fixture.address,
            &Credentials::Pin(pin()),
            |update| progress.push(update),
            &AtomicBool::new(false),
        )
        .unwrap();
    let (_, stream) = serving.join().unwrap().unwrap();
    let (stats, ended) = finish(stream);

    assert!(ended.is_ok(), "{ended:?}");
    assert_eq!(progress.len(), result.steps.len());
    assert!(
        progress
            .iter()
            .zip(&result.steps)
            .all(|(update, step)| update.kbps == step.sample.kbps)
    );

    (result, stats)
}

fn asked(result: &LinkTestResult) -> Vec<u32> {
    result.steps.iter().map(|step| step.sample.kbps).collect()
}

#[test]
fn a_link_test_ramps_to_its_maximum_over_a_real_host_session() {
    let (result, stats) = run_link_test(host_config(), client_config(5, 40));

    assert_eq!(asked(&result), [5_000, 10_000, 20_000, 40_000]);
    assert_eq!(result.outcome, LinkTestOutcome::Ceiling);
    assert_eq!(result.clean_kbps, 40_000);
    assert_eq!(result.suggested_kbps, 32_000);
    assert!(result.paired.is_some());
    assert!(result.rtt.is_some());
    assert!(result.steps.iter().all(|step| step.clean));
    assert!(result.steps.iter().all(|step| {
        let asked = u64::from(step.sample.kbps);

        u64::from(step.sample.goodput_kbps).abs_diff(asked) * 100
            <= asked * GOODPUT_TOLERANCE_PERCENT
    }));

    assert_eq!(stats.frames_sent, 0);
    assert_eq!(stats.cursor_messages_sent, 0);
    assert_eq!(stats.link_test_steps, 4);
    assert_eq!(
        stats.probe_datagrams_sent,
        result
            .steps
            .iter()
            .map(|step| u64::from(step.sample.sent))
            .sum::<u64>()
    );
}

#[test]
fn the_host_maximum_caps_the_rate_and_the_test_bisects_below_it() {
    let (result, stats) = run_link_test(host_capped_at(10), client_config(5, 40));

    assert_eq!(
        asked(&result),
        [5_000, 10_000, 20_000, 15_000, 12_500, 11_250]
    );
    assert_eq!(
        result
            .steps
            .iter()
            .map(|step| step.phase)
            .filter(|phase| *phase == LinkTestPhase::Bisect)
            .count(),
        3
    );
    assert_eq!(result.outcome, LinkTestOutcome::Measured);
    assert_eq!(result.clean_kbps, 10_000);
    assert_eq!(result.suggested_kbps, 8_000);
    assert_eq!(stats.frames_sent, 0);
}

#[test]
fn a_cancelled_link_test_says_goodbye_to_the_host() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(3), fake_factory(&bitrate));
    let cancel = AtomicBool::new(false);

    let outcome = LinkTest::new(client_config(5, 40)).run(
        fixture.address,
        &Credentials::Pin(pin()),
        |_| cancel.store(true, std::sync::atomic::Ordering::Relaxed),
        &cancel,
    );
    let (_, stream) = serving.join().unwrap().unwrap();
    let (stats, ended) = finish(stream);

    assert!(matches!(
        outcome,
        Err(rusplay_client::ClientError::LinkTestCancelled)
    ));
    assert!(ended.is_ok(), "{ended:?}");
    assert_eq!(stats.link_test_steps, 1);
}

fn step(step: u16, kbps: u32) -> ControlMessage {
    ControlMessage::LinkTestStep {
        step,
        kbps,
        duration_ms: STEP_MS,
    }
}

fn reported(client: &TestClient, step: u16) -> bool {
    client.messages.iter().any(|message| {
        matches!(message, ControlMessage::LinkTestSent { step: sent, datagrams } if *sent == step && *datagrams > 0)
    })
}

#[test]
fn a_link_test_session_outlives_the_handshake_timeout_without_video_and_can_still_stream() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(3), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);
    let (_, stream) = serving.join().unwrap().unwrap();

    client.send(step(0, 5_000));

    let first = client.pump_until(|client| reported(client, 0));
    let idle = client.pump(Duration::from_millis(1_000), |client| {
        !client.frames.is_empty()
    });
    let alive = !stream.is_finished();

    client.send(step(1, 5_000));

    let second = client.pump_until(|client| reported(client, 1));

    client.hello();

    let streamed = client.pump_until(|client| !client.frames.is_empty());

    assert!(first);
    assert!(!idle);
    assert!(alive);
    assert!(second);
    assert!(streamed);
    assert!(client.frames[0].keyframe);
    assert!(stream.stats().keepalives_sent > 0);

    stream.stop().unwrap();
}

#[test]
fn a_step_after_the_hello_is_ignored() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(3), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.pump_until(|client| !client.frames.is_empty());
    client.send(step(0, 5_000));

    let answered = client.pump(Duration::from_millis(500), |client| reported(client, 0));

    assert!(!answered);
    assert_eq!(stream.stats().link_test_steps, 0);
    assert_eq!(stream.stats().probe_datagrams_sent, 0);

    stream.stop().unwrap();
}
