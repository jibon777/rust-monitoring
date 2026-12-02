use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SystemMetrics {
    pub hostname: String,
    pub os_name: String,
    pub kernel_version: String,
    pub uptime_secs: u64,
    pub cpu: CpuMetrics,
    pub memory: MemoryMetrics,
    pub network: NetworkMetrics,
    pub alerts: AlertDashboardState,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CpuMetrics {
    pub name: String,
    pub core_count: usize,
    pub total_usage: f32,
    pub per_core_usage: Vec<f32>,
    pub frequency_mhz: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MemoryMetrics {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub usage_percent: f32,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_usage_percent: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NetworkMetrics {
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub interfaces: Vec<NetworkInterface>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NetworkInterface {
    pub name: String,
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum AlertSeverity {
    Info,
    Warning,
    Critical,
    Resolved,
}

impl AlertSeverity {
    pub fn label(&self) -> &'static str {
        match self {
            AlertSeverity::Info => "INFO",
            AlertSeverity::Warning => "WARNING",
            AlertSeverity::Critical => "CRITICAL",
            AlertSeverity::Resolved => "RESOLVED",
        }
    }

    pub fn css_class(&self) -> &'static str {
        match self {
            AlertSeverity::Info => "info",
            AlertSeverity::Warning => "warning",
            AlertSeverity::Critical => "critical",
            AlertSeverity::Resolved => "normal",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AlertConfigView {
    pub enabled: bool,
    pub check_interval_secs: u64,
    pub consecutive_breaches: u32,
    pub cooldown_secs: u64,
    pub cpu_warning_percent: f32,
    pub cpu_critical_percent: f32,
    pub memory_warning_percent: f32,
    pub memory_critical_percent: f32,
    pub notify_on_recovery: bool,
    pub notify_on_server_status: bool,
    pub telegram_configured: bool,
    pub telegram_bot_token_masked: String,
    pub telegram_chat_id: String,
    pub discord_configured: bool,
    pub discord_webhook_masked: String,
    pub slack_configured: bool,
    pub slack_webhook_masked: String,
    pub custom_webhook_configured: bool,
    pub custom_webhook_masked: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AlertConfigUpdate {
    pub enabled: bool,
    pub check_interval_secs: u64,
    pub consecutive_breaches: u32,
    pub cooldown_secs: u64,
    pub cpu_warning_percent: f32,
    pub cpu_critical_percent: f32,
    pub memory_warning_percent: f32,
    pub memory_critical_percent: f32,
    pub notify_on_recovery: bool,
    pub notify_on_server_status: bool,
    pub telegram_bot_token: String,
    pub telegram_chat_id: String,
    pub clear_telegram: bool,
    pub discord_webhook_url: String,
    pub clear_discord: bool,
    pub slack_webhook_url: String,
    pub clear_slack: bool,
    pub custom_webhook_url: String,
    pub clear_custom: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ActiveMetricAlert {
    pub metric: String,
    pub severity: AlertSeverity,
    pub current_value: f32,
    pub threshold: f32,
    pub since: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AlertEvent {
    pub id: u64,
    pub timestamp: String,
    pub severity: AlertSeverity,
    pub source: String,
    pub title: String,
    pub message: String,
    pub delivery_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct AlertDashboardState {
    pub enabled: bool,
    pub any_channel_configured: bool,
    pub active_alerts: Vec<ActiveMetricAlert>,
    pub history: Vec<AlertEvent>,
    pub config: Option<AlertConfigView>,
}
