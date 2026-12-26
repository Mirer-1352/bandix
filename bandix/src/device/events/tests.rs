use super::*;
use crate::command::SubnetInfo;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const MAC: Mac = [2, 0, 0, 0, 0, 2];

fn manager() -> DeviceManager {
    let manager = DeviceManager::new(
        "br-lan".into(),
        SubnetInfo {
            interface_ip: [192, 168, 1, 1],
            subnet_mask: [255, 255, 255, 0],
            interface_mac: [2, 0, 0, 0, 0, 1],
            ipv6_addresses: Vec::new(),
        },
        vec![([192, 168, 1, 0], [255, 255, 255, 0])],
        Arc::new(Mutex::new(HashMap::from([(MAC, "example-device".into())]))),
        false,
    );
    manager.add_offline_device(MAC, Some([192, 168, 1, 100]));
    manager
}

fn sample(manager: &DeviceManager, status: Option<bool>, port: &str) -> Vec<NeighborEventPayload> {
    let mut ports = manager.bridge_port_map.lock().unwrap();
    if port.is_empty() {
        ports.remove(&MAC);
    } else {
        ports.insert(MAC, port.into());
    }
    drop(ports);
    let neighbors = status.into_iter().map(|online| (MAC, online)).collect();
    manager.collect_neighbor_events(&neighbors, 123)
}

fn single(events: Vec<NeighborEventPayload>) -> Value {
    assert_eq!(events.len(), 1);
    serde_json::to_value(&events[0]).unwrap()
}

#[test]
fn startup_gaps_first_observation_and_reconnects_do_not_create_false_moves() {
    let manager = manager();
    let online = Some(true);
    assert!(sample(&manager, online, "").is_empty());
    assert!(sample(&manager, online, "eth2").is_empty());
    assert!(sample(&manager, online, "").is_empty());
    let moved = single(sample(&manager, online, "eth3"));
    assert_eq!(moved["event"], "uplink_changed");
    assert_eq!(moved["previous_uplink"], "eth2");
    assert_eq!(moved["uplink"], "eth3");
    assert!(sample(&manager, online, "eth3").is_empty());
    for status in [Some(false), None] {
        let offline = single(sample(&manager, status, ""));
        assert_eq!(offline["event"], "offline");
        assert!(offline.get("previous_uplink").is_none());
        assert_eq!(offline["uplink"], "");
        assert_eq!(offline["wifi_frequency_mhz"], 0);
        assert_eq!(offline["wifi_channel"], 0);
        assert_eq!(offline["wifi_band"], "");
        assert!(sample(&manager, status, "").is_empty());
        let reconnected = single(sample(&manager, online, "eth2"));
        assert_eq!(reconnected["event"], "online");
        assert!(reconnected.get("previous_uplink").is_none());
    }
}

#[test]
fn deleting_a_device_forgets_its_online_session() {
    let manager = manager();
    assert!(sample(&manager, Some(true), "eth2").is_empty());
    assert!(manager.remove_device(&MAC));
    assert!(sample(&manager, None, "").is_empty());
    manager.add_offline_device(MAC, Some([192, 168, 1, 100]));
    assert_eq!(single(sample(&manager, Some(true), "eth3"))["event"], "online");
}

#[test]
fn primary_frequency_disambiguates_channels_for_online_and_offline() {
    let manager = manager();
    assert!(sample(&manager, None, "").is_empty());
    for (channel, frequency, band) in [
        (5, 2432, "2.4 GHz"),
        (149, 5745, "5 GHz"),
        (5, 5975, "6 GHz"),
        (2, 5935, "6 GHz"),
        (1, 58320, "60 GHz"),
        (5, 0, ""),
    ] {
        let line = format!("channel {channel} ({frequency} MHz), width: 80 MHz, center1: 6105 MHz");
        let radio = WifiRadioInfo::from_iw_info(&line).unwrap();
        manager.wifi_radio_map.lock().unwrap().insert("ra0".into(), radio);
        for (state, event) in [(true, "online"), (false, "offline")] {
            let payload = single(sample(&manager, Some(state), "ra0"));
            assert_eq!(payload["event"], event);
            assert_eq!(payload["connection_type"], "wifi");
            assert_eq!(payload["wifi_channel"], channel);
            assert_eq!(payload["wifi_frequency_mhz"], frequency);
            assert_eq!(payload["wifi_band"], band);
            assert!(payload.get("previous_uplink").is_none());
        }
    }
}

#[test]
fn failed_samples_and_inactive_aliases_do_not_force_a_disconnect() {
    use std::os::unix::process::ExitStatusExt;
    let manager = manager();
    let output = |code, text: String| std::process::Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: text.into_bytes(),
        stderr: Vec::new(),
    };
    assert!(manager.parse_ipv4_neighbor_online_map(&output(1, String::new())).is_err());
    let stale = "192.168.1.100 lladdr 02:00:00:00:00:02 STALE";
    let failed = "192.168.1.101 lladdr 02:00:00:00:00:02 FAILED";
    for lines in [format!("{stale}\n{failed}"), format!("{failed}\n{stale}")] {
        let online = manager.parse_ipv4_neighbor_online_map(&output(0, lines)).unwrap();
        assert_eq!(online.get(&MAC), Some(&true));
    }
}

#[tokio::test]
async fn http_receiver_gets_three_distinct_json_events() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let receiver = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for _ in 0..3 {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut headers).await.unwrap() > 0);
            }
            assert!(headers.starts_with("POST /events HTTP/1.1\r\n"));
            let headers = headers.to_ascii_lowercase();
            assert!(headers.contains("content-type: application/json\r\n"));
            let length = headers.lines().find_map(|h| h.strip_prefix("content-length: ")).unwrap();
            let mut body = vec![0; length.parse().unwrap()];
            reader.read_exact(&mut body).await.unwrap();
            bodies.push(serde_json::from_slice::<Value>(&body).unwrap());
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        }
        bodies
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .unwrap();
    let manager = manager();
    assert!(sample(&manager, None, "").is_empty());
    let mut events = sample(&manager, Some(true), "eth2");
    manager.wifi_radio_map.lock().unwrap().insert(
        "wl0".into(),
        WifiRadioInfo {
            channel: 5,
            frequency_mhz: 5975,
        },
    );
    events.extend(sample(&manager, Some(true), "wl0"));
    manager.wifi_radio_map.lock().unwrap().get_mut("wl0").unwrap().channel = 9;
    assert!(sample(&manager, Some(true), "wl0").is_empty());
    events.extend(sample(&manager, None, ""));
    assert_eq!(events.len(), 3);
    for event in events {
        assert_eq!(event.post(&client, &url).await.unwrap().status(), 204);
    }
    let received = receiver.await.unwrap();
    assert_eq!(
        received[0],
        json!({
            "ts_ms":123, "event":"online", "mac":"02:00:00:00:00:02", "ip":"192.168.1.100",
            "hostname":"example-device", "connection_type":"wired", "uplink":"eth2",
            "wifi_channel":0, "wifi_frequency_mhz":0, "wifi_band":""
        })
    );
    assert_eq!(
        received[1],
        json!({
            "ts_ms":123, "event":"uplink_changed", "mac":"02:00:00:00:00:02", "ip":"192.168.1.100",
            "hostname":"example-device", "connection_type":"wifi", "previous_uplink":"eth2", "uplink":"wl0",
            "wifi_channel":5, "wifi_frequency_mhz":5975, "wifi_band":"6 GHz"
        })
    );
    assert_eq!(received[2]["event"], "offline");
    assert!(received[2].get("previous_uplink").is_none());
}
