use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use log::{error, info, warn};
use serde_json::Value;

use crate::platform::PlatformEvent;

/// Messages parsed from the parent process.
#[derive(Debug)]
pub enum ControlMessage {
    CreateOutgoingCall { call_id: u64, peer_id: String },
    Proceed { call_id: u64, ice_servers: Vec<IceServerConfig>, hide_ip: bool },
    ReceivedOffer {
        call_id: u64,
        peer_id: String,
        sender_device_id: u32,
        opaque: Vec<u8>,
        age_ms: u64,
        sender_identity_key: Vec<u8>,
        receiver_identity_key: Vec<u8>,
    },
    ReceivedAnswer {
        opaque: Vec<u8>,
        sender_device_id: u32,
        sender_identity_key: Vec<u8>,
        receiver_identity_key: Vec<u8>,
    },
    ReceivedIce { candidates: Vec<Vec<u8>>, sender_device_id: u32 },
    ReceivedHangup { sender_device_id: u32, hangup_type: i32, device_id: u32 },
    ReceivedBusy { sender_device_id: u32 },
    Accept,
    Hangup,
}

#[derive(Debug, Clone)]
pub struct IceServerConfig {
    pub username: String,
    pub password: String,
    pub urls: Vec<String>,
}

/// Parse a JSON line into a ControlMessage.
pub fn parse_message(line: &str) -> Result<ControlMessage> {
    let v: Value = serde_json::from_str(line).context("invalid JSON")?;
    let msg_type = v["type"].as_str().unwrap_or("");

    match msg_type {
        "createOutgoingCall" => Ok(ControlMessage::CreateOutgoingCall {
            call_id: v["callId"].as_u64().unwrap_or(0),
            peer_id: v["peerId"].as_str().unwrap_or("").to_string(),
        }),
        "proceed" => {
            let ice_servers = if let Some(servers) = v["iceServers"].as_array() {
                servers
                    .iter()
                    .map(|s| IceServerConfig {
                        username: s["username"].as_str().unwrap_or("").to_string(),
                        password: s["password"].as_str().unwrap_or("").to_string(),
                        urls: s["urls"]
                            .as_array()
                            .map(|urls| {
                                urls.iter()
                                    .filter_map(|u| u.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Ok(ControlMessage::Proceed {
                call_id: v["callId"].as_u64().unwrap_or(0),
                ice_servers,
                hide_ip: v["hideIp"].as_bool().unwrap_or(false),
            })
        }
        "receivedOffer" => Ok(ControlMessage::ReceivedOffer {
            call_id: v["callId"].as_u64().unwrap_or(0),
            peer_id: v["peerId"].as_str().unwrap_or("remote").to_string(),
            sender_device_id: v["senderDeviceId"].as_u64().unwrap_or(1) as u32,
            opaque: BASE64
                .decode(v["opaque"].as_str().unwrap_or(""))
                .unwrap_or_default(),
            age_ms: v["age"].as_u64().unwrap_or(0),
            sender_identity_key: BASE64
                .decode(v["senderIdentityKey"].as_str().unwrap_or(""))
                .unwrap_or_default(),
            receiver_identity_key: BASE64
                .decode(v["receiverIdentityKey"].as_str().unwrap_or(""))
                .unwrap_or_default(),
        }),
        "receivedAnswer" => Ok(ControlMessage::ReceivedAnswer {
            opaque: BASE64
                .decode(v["opaque"].as_str().unwrap_or(""))
                .unwrap_or_default(),
            sender_device_id: v["senderDeviceId"].as_u64().unwrap_or(1) as u32,
            sender_identity_key: BASE64
                .decode(v["senderIdentityKey"].as_str().unwrap_or(""))
                .unwrap_or_default(),
            receiver_identity_key: BASE64
                .decode(v["receiverIdentityKey"].as_str().unwrap_or(""))
                .unwrap_or_default(),
        }),
        "receivedIce" => {
            let candidates = if let Some(arr) = v["candidates"].as_array() {
                arr.iter()
                    .filter_map(|c| {
                        let b64 = c.as_str()?;
                        BASE64.decode(b64).ok()
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let sender_device_id = v["senderDeviceId"].as_u64().unwrap_or(1) as u32;
            Ok(ControlMessage::ReceivedIce { candidates, sender_device_id })
        }
        "receivedHangup" => Ok(ControlMessage::ReceivedHangup {
            sender_device_id: required_device_id(&v, "senderDeviceId")?,
            hangup_type: i32::try_from(v["hangupType"].as_i64().context("missing hangup type")?)
                .context("invalid hangup type")?,
            device_id: if v.get("deviceId").is_some() { required_device_id(&v, "deviceId")? } else { 0 },
        }),
        "receivedBusy" => Ok(ControlMessage::ReceivedBusy {
            sender_device_id: required_device_id(&v, "senderDeviceId")?,
        }),
        "accept" => Ok(ControlMessage::Accept),
        "hangup" => Ok(ControlMessage::Hangup),
        _ => bail!("unknown message type: {}", msg_type),
    }
}

fn required_device_id(value: &Value, field: &str) -> Result<u32> {
    u32::try_from(value[field].as_u64().context(format!("missing or invalid {field}"))?)
        .context(format!("{field} exceeds device ID range"))
}

/// Runs the control channel over stdin (reading) and stdout (writing).
///
/// Returns a channel receiver for incoming control messages and a writer for
/// sending events to the parent.
pub struct ControlChannel {
    pub msg_receiver: mpsc::Receiver<ControlMessage>,
    pub writer: ControlWriter,
}

#[derive(Clone)]
pub struct ControlWriter {
    sender: mpsc::Sender<String>,
}

impl ControlWriter {
    pub fn send_line(&self, line: &str) {
        if let Err(e) = self.sender.send(line.to_string()) {
            error!("Failed to send to control writer: {}", e);
        }
    }

    pub fn send_event(&self, event: &PlatformEvent) {
        self.send_line(&event.to_json());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_remote_hangup_and_busy() {
        let hangup = parse_message(r#"{"type":"receivedHangup","senderDeviceId":7,"hangupType":1,"deviceId":2}"#).unwrap();
        assert!(matches!(hangup, ControlMessage::ReceivedHangup { sender_device_id: 7, hangup_type: 1, device_id: 2 }));
        let busy = parse_message(r#"{"type":"receivedBusy","senderDeviceId":3}"#).unwrap();
        assert!(matches!(busy, ControlMessage::ReceivedBusy { sender_device_id: 3 }));
        let normal = parse_message(r#"{"type":"receivedHangup","senderDeviceId":1,"hangupType":0}"#).unwrap();
        assert!(matches!(normal, ControlMessage::ReceivedHangup { device_id: 0, .. }));
    }

    #[test]
    fn reject_invalid_remote_devices() {
        for value in ["-1", "4294967296", "null", "1.5", "\"2\""] {
            assert!(parse_message(&format!(r#"{{"type":"receivedBusy","senderDeviceId":{value}}}"#)).is_err());
        }
        assert!(parse_message(r#"{"type":"receivedHangup","senderDeviceId":1,"hangupType":4294967296}"#).is_err());
        assert!(parse_message(r#"{"type":"receivedBusy"}"#).is_err());
    }

    // --- parse_message tests ---

    #[test]
    fn parse_create_outgoing_call() {
        let msg = parse_message(
            r#"{"type":"createOutgoingCall","callId":42,"peerId":"abc-def"}"#,
        )
        .unwrap();
        match msg {
            ControlMessage::CreateOutgoingCall { call_id, peer_id } => {
                assert_eq!(call_id, 42);
                assert_eq!(peer_id, "abc-def");
            }
            _ => panic!("expected CreateOutgoingCall, got {:?}", msg),
        }
    }

    #[test]
    fn parse_proceed_with_ice_servers() {
        let json = r#"{
            "type": "proceed",
            "callId": 99,
            "hideIp": true,
            "iceServers": [
                {
                    "username": "user1",
                    "password": "pass1",
                    "urls": ["turn:example.com:3478", "stun:example.com:3478"]
                },
                {
                    "username": "user2",
                    "password": "pass2",
                    "urls": ["turn:other.com:443"]
                }
            ]
        }"#;
        let msg = parse_message(json).unwrap();
        match msg {
            ControlMessage::Proceed {
                call_id,
                ice_servers,
                hide_ip,
            } => {
                assert_eq!(call_id, 99);
                assert!(hide_ip);
                assert_eq!(ice_servers.len(), 2);
                assert_eq!(ice_servers[0].username, "user1");
                assert_eq!(ice_servers[0].password, "pass1");
                assert_eq!(ice_servers[0].urls.len(), 2);
                assert_eq!(ice_servers[0].urls[0], "turn:example.com:3478");
                assert_eq!(ice_servers[1].username, "user2");
                assert_eq!(ice_servers[1].urls.len(), 1);
            }
            _ => panic!("expected Proceed, got {:?}", msg),
        }
    }

    #[test]
    fn parse_proceed_no_ice_servers() {
        let msg = parse_message(r#"{"type":"proceed","callId":1}"#).unwrap();
        match msg {
            ControlMessage::Proceed {
                call_id,
                ice_servers,
                hide_ip,
            } => {
                assert_eq!(call_id, 1);
                assert!(!hide_ip);
                assert!(ice_servers.is_empty());
            }
            _ => panic!("expected Proceed, got {:?}", msg),
        }
    }

    #[test]
    fn parse_received_offer() {
        // "aGVsbG8=" is base64 for "hello"
        let json = r#"{
            "type": "receivedOffer",
            "callId": 100,
            "peerId": "0b949a17-dc53-41b1-9ebc-dea99cb93920",
            "senderDeviceId": 3,
            "opaque": "aGVsbG8=",
            "age": 500,
            "senderIdentityKey": "AQID",
            "receiverIdentityKey": "BAUG"
        }"#;
        let msg = parse_message(json).unwrap();
        match msg {
            ControlMessage::ReceivedOffer {
                call_id,
                peer_id,
                sender_device_id,
                opaque,
                age_ms,
                sender_identity_key,
                receiver_identity_key,
            } => {
                assert_eq!(call_id, 100);
                assert_eq!(peer_id, "0b949a17-dc53-41b1-9ebc-dea99cb93920");
                assert_eq!(sender_device_id, 3);
                assert_eq!(opaque, b"hello");
                assert_eq!(age_ms, 500);
                assert_eq!(sender_identity_key, vec![1, 2, 3]);
                assert_eq!(receiver_identity_key, vec![4, 5, 6]);
            }
            _ => panic!("expected ReceivedOffer, got {:?}", msg),
        }
    }

    #[test]
    fn parse_received_answer() {
        let json = r#"{
            "type": "receivedAnswer",
            "opaque": "AQID",
            "senderDeviceId": 2,
            "senderIdentityKey": "BAUG",
            "receiverIdentityKey": "BwgJ"
        }"#;
        let msg = parse_message(json).unwrap();
        match msg {
            ControlMessage::ReceivedAnswer {
                opaque,
                sender_device_id,
                sender_identity_key,
                receiver_identity_key,
            } => {
                assert_eq!(opaque, vec![1, 2, 3]);
                assert_eq!(sender_device_id, 2);
                assert_eq!(sender_identity_key, vec![4, 5, 6]);
                assert_eq!(receiver_identity_key, vec![7, 8, 9]);
            }
            _ => panic!("expected ReceivedAnswer, got {:?}", msg),
        }
    }

    #[test]
    fn parse_received_ice() {
        // Two base64-encoded candidates
        let json = r#"{"type":"receivedIce","senderDeviceId":3,"candidates":["AQID","BAUG"]}"#;
        let msg = parse_message(json).unwrap();
        match msg {
            ControlMessage::ReceivedIce { candidates, sender_device_id } => {
                assert_eq!(sender_device_id, 3);
                assert_eq!(candidates.len(), 2);
                assert_eq!(candidates[0], vec![1, 2, 3]);
                assert_eq!(candidates[1], vec![4, 5, 6]);
            }
            _ => panic!("expected ReceivedIce, got {:?}", msg),
        }
    }

    #[test]
    fn parse_received_ice_empty() {
        let msg = parse_message(r#"{"type":"receivedIce","candidates":[]}"#).unwrap();
        match msg {
            ControlMessage::ReceivedIce { candidates, sender_device_id } => {
                assert_eq!(sender_device_id, 1);
                assert!(candidates.is_empty());
            }
            _ => panic!("expected ReceivedIce, got {:?}", msg),
        }
    }

    #[test]
    fn parse_accept() {
        let msg = parse_message(r#"{"type":"accept"}"#).unwrap();
        assert!(matches!(msg, ControlMessage::Accept));
    }

    #[test]
    fn parse_hangup() {
        let msg = parse_message(r#"{"type":"hangup"}"#).unwrap();
        assert!(matches!(msg, ControlMessage::Hangup));
    }

    #[test]
    fn parse_unknown_type_fails() {
        let result = parse_message(r#"{"type":"foobar"}"#);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("unknown message type"));
    }

    #[test]
    fn parse_invalid_json_fails() {
        let result = parse_message("not json at all");
        assert!(result.is_err());
    }

    #[test]
    fn parse_missing_type_fails() {
        let result = parse_message(r#"{"callId":1}"#);
        assert!(result.is_err());
    }
}

/// Start the control channel using stdin for reading and stdout for writing.
///
/// `stdin_reader` is the remaining stdin after the config line has been read.
pub fn start_control_channel(
    stdin_reader: BufReader<std::io::Stdin>,
    input_device_name: &str,
    output_device_name: &str,
) -> Result<ControlChannel> {
    let (msg_sender, msg_receiver) = mpsc::channel::<ControlMessage>();
    let (write_sender, write_receiver) = mpsc::channel::<String>();
    let writer = ControlWriter {
        sender: write_sender,
    };

    // Send ready message on stdout
    let ready_msg = format!(
        r#"{{"type":"ready","inputDeviceName":"{}","outputDeviceName":"{}","signalingVersion":2}}"#,
        input_device_name, output_device_name
    );
    writer.send_line(&ready_msg);
    writer.send_line(r#"{"type":"signalingCapabilities","version":2}"#);

    // Spawn stdout writer thread
    std::thread::spawn(move || {
        let stdout = std::io::stdout();
        let mut stdout = stdout.lock();
        for line in write_receiver {
            if let Err(e) = writeln!(stdout, "{}", line) {
                error!("Failed to write to stdout: {}", e);
                break;
            }
            if let Err(e) = stdout.flush() {
                error!("Failed to flush stdout: {}", e);
                break;
            }
        }
    });

    // Spawn stdin reader thread
    std::thread::spawn(move || {
        for line in stdin_reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(e) => {
                    info!("stdin read ended: {}", e);
                    break;
                }
            };

            if line.trim().is_empty() {
                continue;
            }

            let msg = match parse_message(&line) {
                Ok(m) => m,
                Err(e) => {
                    warn!("Failed to parse control message: {} (line: {})", e, line);
                    continue;
                }
            };

            if let Err(e) = msg_sender.send(msg) {
                info!("Control message receiver dropped: {}", e);
                break;
            }
        }
    });

    Ok(ControlChannel {
        msg_receiver,
        writer,
    })
}
