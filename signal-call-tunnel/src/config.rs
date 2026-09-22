use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Config {
    pub call_id: u64,
    pub is_outgoing: bool,
    pub local_device_id: u32,
    pub input_device_name: Option<String>,
    pub output_device_name: Option<String>,
}

pub fn audio_config(mode: Option<&str>) -> anyhow::Result<ringrtc::webrtc::peer_connection_factory::AudioConfig> {
    use ringrtc::webrtc::peer_connection_factory::AudioConfig;
    match mode {
        None | Some("0") => Ok(AudioConfig::default()),
        Some("1") => Ok(AudioConfig {
            high_pass_filter_enabled: false,
            aec_enabled: false,
            ns_enabled: false,
            agc_enabled: false,
        }),
        Some(_) => anyhow::bail!("SIGNAL_CALL_TUNNEL_GENERATED_AUDIO must be 0 or 1"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_audio_bypasses_acoustic_processing() {
        let config = audio_config(Some("1")).unwrap();
        assert!(!config.high_pass_filter_enabled);
        assert!(!config.aec_enabled);
        assert!(!config.ns_enabled);
        assert!(!config.agc_enabled);
    }

    #[test]
    fn microphone_processing_is_default() {
        for mode in [None, Some("0")] {
            let config = audio_config(mode).unwrap();
            assert!(config.high_pass_filter_enabled);
            assert!(config.aec_enabled);
            assert!(config.ns_enabled);
            assert!(config.agc_enabled);
        }
        assert!(audio_config(Some("yes")).is_err());
    }

    #[test]
    fn deserialize_valid_config() {
        let json = r#"{
            "call_id": 12345678,
            "is_outgoing": true,
            "local_device_id": 1
        }"#;
        let config: Config = serde_json::from_str(json).unwrap();
        assert_eq!(config.call_id, 12345678);
        assert!(config.is_outgoing);
        assert_eq!(config.local_device_id, 1);
        assert!(config.input_device_name.is_none());
        assert!(config.output_device_name.is_none());
    }

    #[test]
    fn deserialize_with_device_names() {
        let json = r#"{
            "call_id": 99,
            "is_outgoing": false,
            "local_device_id": 2,
            "input_device_name": "signal_input",
            "output_device_name": "signal_output"
        }"#;
        let config: Config = serde_json::from_str(json).unwrap();
        assert_eq!(config.call_id, 99);
        assert!(!config.is_outgoing);
        assert_eq!(config.local_device_id, 2);
        assert_eq!(config.input_device_name.as_deref(), Some("signal_input"));
        assert_eq!(config.output_device_name.as_deref(), Some("signal_output"));
    }

    #[test]
    fn deserialize_missing_field_fails() {
        let json = r#"{
            "call_id": 1,
            "is_outgoing": true
        }"#;
        let result: Result<Config, _> = serde_json::from_str(json);
        assert!(result.is_err());
    }

    #[test]
    fn deserialize_wrong_type_fails() {
        let json = r#"{
            "call_id": "not_a_number",
            "is_outgoing": true,
            "local_device_id": 1
        }"#;
        let result: Result<Config, _> = serde_json::from_str(json);
        assert!(result.is_err());
    }

    #[test]
    fn deserialize_extra_fields_ok() {
        let json = r#"{
            "call_id": 1,
            "is_outgoing": true,
            "local_device_id": 1,
            "extra_field": "ignored"
        }"#;
        let config: Config = serde_json::from_str(json).unwrap();
        assert_eq!(config.call_id, 1);
    }
}
