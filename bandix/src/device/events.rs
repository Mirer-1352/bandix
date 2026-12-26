use super::{DeviceManager, WifiRadioInfo};
use serde::Serialize;
use std::collections::HashMap;

type Mac = [u8; 6];

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Change {
    Online,
    Offline,
    UplinkChanged { previous_uplink: String },
}

#[derive(Serialize)]
pub(super) struct NeighborEventPayload {
    ts_ms: u64,
    #[serde(flatten)]
    change: Change,
    mac: String,
    ip: String,
    hostname: String,
    connection_type: String,
    uplink: String,
    wifi_channel: u32,
    wifi_frequency_mhz: u32,
    wifi_band: &'static str,
}

impl NeighborEventPayload {
    pub(super) async fn post(&self, client: &reqwest::Client, url: &str) -> reqwest::Result<reqwest::Response> {
        client.post(url).json(self).send().await
    }
}

#[derive(Default)]
pub(super) struct NeighborEvents {
    initialized: bool,
    // Membership means online. Empty means no port has been seen this session.
    online: HashMap<Mac, String>,
}

impl NeighborEvents {
    pub(super) fn forget(&mut self, mac: &Mac) {
        self.online.remove(mac);
    }

    fn observe(&mut self, neighbors: &HashMap<Mac, bool>, ports: &HashMap<Mac, String>) -> Vec<(Mac, Change)> {
        let mut changes = Vec::new();
        // Both explicit failures and disappearance end the session.
        self.online.retain(|mac, _| {
            let keep = neighbors.get(mac) == Some(&true);
            if !keep {
                changes.push((*mac, Change::Offline));
            }
            keep
        });
        for (&mac, &online) in neighbors {
            if !online {
                continue;
            }
            let port = ports.get(&mac).map(String::as_str).unwrap_or_default();
            if let Some(last) = self.online.get_mut(&mac) {
                // A missing FDB entry is a gap in observation, not a port change.
                if !port.is_empty() && last.as_str() != port {
                    let previous_uplink = std::mem::replace(last, port.to_owned());
                    if !previous_uplink.is_empty() {
                        changes.push((mac, Change::UplinkChanged { previous_uplink }));
                    }
                }
            } else {
                self.online.insert(mac, port.to_owned());
                if self.initialized {
                    changes.push((mac, Change::Online));
                }
            }
        }
        self.initialized = true;
        changes
    }
}

fn wifi_band(frequency_mhz: u32) -> &'static str {
    match frequency_mhz {
        2400..=2500 => "2.4 GHz",
        4900..=5924 => "5 GHz",
        5925..=7125 => "6 GHz",
        57000..=71000 => "60 GHz",
        _ => "",
    }
}

impl DeviceManager {
    pub(super) fn collect_neighbor_events(&self, neighbors: &HashMap<Mac, bool>, ts_ms: u64) -> Vec<NeighborEventPayload> {
        // Release both locks before looking up devices (remove_device locks devices first).
        let changes = {
            let mut events = self.neighbor_events.lock().unwrap();
            let ports = self.bridge_port_map.lock().unwrap();
            events.observe(neighbors, &ports)
        };
        changes
            .into_iter()
            .filter_map(|(mac, change)| {
                let device = self.get_device_by_mac(&mac)?;
                let connection_type = self.resolve_connection_type(&mac);
                let uplink = self.bridge_port_map.lock().unwrap().get(&mac).cloned().unwrap_or_default();
                // Use the same primary channel/frequency pair as the traffic API.
                let radio = if connection_type == "wifi" {
                    self.wifi_radio_map.lock().unwrap().get(&uplink).copied().unwrap_or_default()
                } else {
                    WifiRadioInfo::default()
                };
                Some(NeighborEventPayload {
                    ts_ms,
                    change,
                    mac: crate::utils::format_utils::format_mac(&mac),
                    ip: std::net::Ipv4Addr::from(device.get_current_ipv4()).to_string(),
                    hostname: device.hostname,
                    connection_type,
                    uplink,
                    wifi_channel: radio.channel,
                    wifi_frequency_mhz: radio.frequency_mhz,
                    wifi_band: wifi_band(radio.frequency_mhz),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
