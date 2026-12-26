# Device event payloads

## 设备推送（中文）

沿用 LuCI 的 `traffic_event_url` 或命令行 `--traffic-event-url`。留空时关闭推送。
推送使用 HTTP POST JSON，接收端需要允许下列事件及新增字段。

- `online` 和 `offline` 保留原六个字段，另带 `uplink`（当前桥端口）、`wifi_channel`（信道）、`wifi_frequency_mhz`（主频率，MHz）和 `wifi_band`（频段）。
- 持续在线的设备从一个已知端口换到另一个端口时发 `uplink_changed`。只有这个事件带 `previous_uplink`（原端口），`uplink` 为新端口。
- 首次采样静默。首次发现端口、桥表暂时丢失、仅信道变化均不报切换。离线或删除设备后清除端口记录，重连只报上线。
- 未知的数字为 `0`，未知的字符串为空串。离线时桥表记录可能已消失，此时没有可报告的当前端口。信道和频率与设备列表共用本机 `iw` 数据，频段由频率判断。
- 每 30 秒采样。端口反映主路由看到的接入位置。外接 AP 后面的终端可能显示为有线，同端口内的 Mesh 漫游无法识别。
- 在线判断仍基于 IPv4 邻居，`STALE` 继续视为在线。读取命令失败则跳过事件判断。同一 MAC 有多个地址时，任一地址在线即视为在线。

## HTTP interface

The configured device event URL receives HTTP POST JSON. Existing fields
(`ts_ms`, `event`, `mac`, `ip`, `hostname`, `connection_type`) are retained.

Additional fields:

| Field | Meaning | Unknown / not applicable |
| --- | --- | --- |
| `uplink` | Bridge port observed for the device, e.g. `eth2` or `phy1-ap0` | `""` |
| `wifi_channel` | Local Wi-Fi channel | `0` |
| `wifi_frequency_mhz` | Local Wi-Fi frequency from `iw dev … info` | `0` |
| `wifi_band` | `2.4 GHz`, `5 GHz`, `6 GHz`, or `60 GHz`, determined from frequency | `""` |

When a device remains online and its known bridge port changes, a separate
`uplink_changed` event includes `previous_uplink` and the new `uplink`:

```json
{
  "ts_ms": 1788744035758,
  "event": "uplink_changed",
  "mac": "02:00:00:00:00:02",
  "ip": "192.168.1.100",
  "hostname": "example-device",
  "connection_type": "wired",
  "previous_uplink": "eth2",
  "uplink": "eth3",
  "wifi_channel": 0,
  "wifi_frequency_mhz": 0,
  "wifi_band": ""
}
```

Startup and the first known port only establish a baseline. Missing forwarding
database entries do not generate changes; the last known port is retained while
the device remains online. Going offline clears that baseline, so reconnecting
does not generate an additional port-change event. `previous_uplink` is omitted
from online/offline events.

## Limits

- Sampling currently occurs every 30 seconds. Intermediate moves can be missed;
  timestamps indicate observation time. HTTP delivery order is not guaranteed.
- This observes the router's bridge port, not an AP/BSSID association. Clients of
  external APs can appear as `wired`. Mesh changes behind an unchanged ingress
  port are invisible; a backhaul path change can also change the observed port.
- Local Wi-Fi details may be unavailable after disconnection. A channel change
  alone does not trigger an event.
- IPv4 neighbors in REACHABLE, STALE, DELAY or PROBE count as online. Any online
  address keeps a MAC online. A failed IPv4 neighbor command skips the sample.
  Cached STALE entries can still delay offline detection.
- Receivers with strict schemas must allow the additional fields and event type.

## Validation

With the project's Rust/eBPF build dependencies installed:

```sh
cargo test -p bandix --bin bandix device::
```

Tests include a loopback HTTP receiver, port changes, missing entries,
disconnects, reconnects, deletion, IPv4 aliases, and overlapping Wi-Fi channels.
