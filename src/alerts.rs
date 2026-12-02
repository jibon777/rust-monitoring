use crate::models::{
    ActiveMetricAlert, AlertConfigUpdate, AlertConfigView, AlertDashboardState, AlertEvent,
    AlertSeverity,
};
use chrono::Local;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use sysinfo::System;
use tokio::sync::RwLock;

const MAX_HISTORY_LEN: usize = 100;
const HYSTERESIS_OFFSET: f32 = 5.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlertConfig {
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
    pub discord_webhook_url: String,
    pub slack_webhook_url: String,
    pub custom_webhook_url: String,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            check_interval_secs: 5,
            consecutive_breaches: 3,
            cooldown_secs: 300,
            cpu_warning_percent: 70.0,
            cpu_critical_percent: 90.0,
            memory_warning_percent: 75.0,
            memory_critical_percent: 90.0,
            notify_on_recovery: true,
            notify_on_server_status: true,
            telegram_bot_token: String::new(),
            telegram_chat_id: String::new(),
            discord_webhook_url: String::new(),
            slack_webhook_url: String::new(),
            custom_webhook_url: String::new(),
        }
    }
}

impl AlertConfig {
    fn config_path() -> PathBuf {
        std::env::var("ALERT_CONFIG_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("alerts-config.json"))
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let mut cfg = if let Ok(raw) = std::fs::read_to_string(&path) {
            serde_json::from_str::<AlertConfig>(&raw).unwrap_or_default()
        } else {
            Self::default()
        };

        // Allow environment variables to seed/override when fields are empty or explicitly provided
        if let Ok(v) = std::env::var("ALERT_ENABLED") {
            cfg.enabled = matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on");
        }
        if let Ok(v) = std::env::var("ALERT_CPU_WARNING") {
            if let Ok(n) = v.parse::<f32>() {
                cfg.cpu_warning_percent = n;
            }
        }
        if let Ok(v) = std::env::var("ALERT_CPU_CRITICAL") {
            if let Ok(n) = v.parse::<f32>() {
                cfg.cpu_critical_percent = n;
            }
        }
        if let Ok(v) = std::env::var("ALERT_MEM_WARNING") {
            if let Ok(n) = v.parse::<f32>() {
                cfg.memory_warning_percent = n;
            }
        }
        if let Ok(v) = std::env::var("ALERT_MEM_CRITICAL") {
            if let Ok(n) = v.parse::<f32>() {
                cfg.memory_critical_percent = n;
            }
        }
        if let Ok(v) = std::env::var("ALERT_COOLDOWN_SECS") {
            if let Ok(n) = v.parse::<u64>() {
                cfg.cooldown_secs = n;
            }
        }
        if let Ok(v) = std::env::var("ALERT_CONSECUTIVE_CHECKS") {
            if let Ok(n) = v.parse::<u32>() {
                cfg.consecutive_breaches = n;
            }
        }
        if let Ok(v) = std::env::var("ALERT_TELEGRAM_BOT_TOKEN") {
            if cfg.telegram_bot_token.is_empty() && !v.trim().is_empty() {
                cfg.telegram_bot_token = v.trim().to_string();
            }
        }
        if let Ok(v) = std::env::var("ALERT_TELEGRAM_CHAT_ID") {
            if cfg.telegram_chat_id.is_empty() && !v.trim().is_empty() {
                cfg.telegram_chat_id = v.trim().to_string();
            }
        }
        if let Ok(v) = std::env::var("ALERT_DISCORD_WEBHOOK_URL") {
            if cfg.discord_webhook_url.is_empty() && !v.trim().is_empty() {
                cfg.discord_webhook_url = v.trim().to_string();
            }
        }
        if let Ok(v) = std::env::var("ALERT_SLACK_WEBHOOK_URL") {
            if cfg.slack_webhook_url.is_empty() && !v.trim().is_empty() {
                cfg.slack_webhook_url = v.trim().to_string();
            }
        }
        if let Ok(v) = std::env::var("ALERT_CUSTOM_WEBHOOK_URL") {
            if cfg.custom_webhook_url.is_empty() && !v.trim().is_empty() {
                cfg.custom_webhook_url = v.trim().to_string();
            }
        }

        cfg.normalize();
        cfg
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            if let Err(err) = std::fs::write(&path, json) {
                tracing::warn!("Failed to persist alert config to {:?}: {}", path, err);
            }
        }
    }

    pub fn normalize(&mut self) {
        self.check_interval_secs = self.check_interval_secs.clamp(2, 3600);
        self.consecutive_breaches = self.consecutive_breaches.clamp(1, 60);
        self.cooldown_secs = self.cooldown_secs.clamp(10, 86_400);

        self.cpu_warning_percent = self.cpu_warning_percent.clamp(1.0, 100.0);
        self.cpu_critical_percent = self
            .cpu_critical_percent
            .clamp(self.cpu_warning_percent, 100.0);

        self.memory_warning_percent = self.memory_warning_percent.clamp(1.0, 100.0);
        self.memory_critical_percent = self
            .memory_critical_percent
            .clamp(self.memory_warning_percent, 100.0);
    }

    pub fn has_telegram(&self) -> bool {
        !self.telegram_bot_token.trim().is_empty() && !self.telegram_chat_id.trim().is_empty()
    }

    pub fn has_discord(&self) -> bool {
        !self.discord_webhook_url.trim().is_empty()
    }

    pub fn has_slack(&self) -> bool {
        !self.slack_webhook_url.trim().is_empty()
    }

    pub fn has_custom(&self) -> bool {
        !self.custom_webhook_url.trim().is_empty()
    }

    pub fn any_channel_configured(&self) -> bool {
        self.has_telegram() || self.has_discord() || self.has_slack() || self.has_custom()
    }

    pub fn to_view(&self) -> AlertConfigView {
        AlertConfigView {
            enabled: self.enabled,
            check_interval_secs: self.check_interval_secs,
            consecutive_breaches: self.consecutive_breaches,
            cooldown_secs: self.cooldown_secs,
            cpu_warning_percent: self.cpu_warning_percent,
            cpu_critical_percent: self.cpu_critical_percent,
            memory_warning_percent: self.memory_warning_percent,
            memory_critical_percent: self.memory_critical_percent,
            notify_on_recovery: self.notify_on_recovery,
            notify_on_server_status: self.notify_on_server_status,
            telegram_configured: self.has_telegram(),
            telegram_bot_token_masked: mask_secret(&self.telegram_bot_token),
            telegram_chat_id: self.telegram_chat_id.clone(),
            discord_configured: self.has_discord(),
            discord_webhook_masked: mask_secret(&self.discord_webhook_url),
            slack_configured: self.has_slack(),
            slack_webhook_masked: mask_secret(&self.slack_webhook_url),
            custom_webhook_configured: self.has_custom(),
            custom_webhook_masked: mask_secret(&self.custom_webhook_url),
        }
    }

    pub fn apply_update(&mut self, update: AlertConfigUpdate) {
        self.enabled = update.enabled;
        self.check_interval_secs = update.check_interval_secs;
        self.consecutive_breaches = update.consecutive_breaches;
        self.cooldown_secs = update.cooldown_secs;
        self.cpu_warning_percent = update.cpu_warning_percent;
        self.cpu_critical_percent = update.cpu_critical_percent;
        self.memory_warning_percent = update.memory_warning_percent;
        self.memory_critical_percent = update.memory_critical_percent;
        self.notify_on_recovery = update.notify_on_recovery;
        self.notify_on_server_status = update.notify_on_server_status;

        self.telegram_chat_id = update.telegram_chat_id.trim().to_string();
        if update.clear_telegram {
            self.telegram_bot_token.clear();
            self.telegram_chat_id.clear();
        } else if !update.telegram_bot_token.trim().is_empty() {
            self.telegram_bot_token = update.telegram_bot_token.trim().to_string();
        }

        if update.clear_discord {
            self.discord_webhook_url.clear();
        } else if !update.discord_webhook_url.trim().is_empty() {
            self.discord_webhook_url = update.discord_webhook_url.trim().to_string();
        }

        if update.clear_slack {
            self.slack_webhook_url.clear();
        } else if !update.slack_webhook_url.trim().is_empty() {
            self.slack_webhook_url = update.slack_webhook_url.trim().to_string();
        }

        if update.clear_custom {
            self.custom_webhook_url.clear();
        } else if !update.custom_webhook_url.trim().is_empty() {
            self.custom_webhook_url = update.custom_webhook_url.trim().to_string();
        }

        self.normalize();
    }
}

fn mask_secret(secret: &str) -> String {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let prefix: String = chars.iter().take(6).collect();
    let suffix: String = chars.iter().skip(chars.len() - 4).collect();
    format!("{prefix}••••{suffix}")
}

#[derive(Clone, Debug, Default)]
struct MetricTracker {
    breach_streak: u32,
    recovery_streak: u32,
    active_level: Option<AlertSeverity>,
    active_since: Option<String>,
    last_notified_at: Option<Instant>,
    last_value: f32,
    last_threshold: f32,
}

impl MetricTracker {
    fn reset(&mut self) {
        self.breach_streak = 0;
        self.recovery_streak = 0;
        self.active_level = None;
        self.active_since = None;
        self.last_notified_at = None;
    }

    fn evaluate(
        &mut self,
        metric_name: &str,
        value: f32,
        warning_threshold: f32,
        critical_threshold: f32,
        consecutive_required: u32,
        cooldown: Duration,
        notify_on_recovery: bool,
        now: Instant,
        now_str: &str,
    ) -> Option<PendingNotification> {
        let instant_breach = if value >= critical_threshold {
            Some((AlertSeverity::Critical, critical_threshold))
        } else if value >= warning_threshold {
            Some((AlertSeverity::Warning, warning_threshold))
        } else {
            None
        };

        if let Some((level, threshold)) = instant_breach {
            self.recovery_streak = 0;
            self.breach_streak = self.breach_streak.saturating_add(1);
            self.last_value = value;
            self.last_threshold = threshold;

            if self.breach_streak < consecutive_required {
                return None;
            }

            let should_notify = match &self.active_level {
                None => {
                    self.active_level = Some(level.clone());
                    self.active_since = Some(now_str.to_string());
                    true
                }
                Some(AlertSeverity::Warning) if level == AlertSeverity::Critical => {
                    self.active_level = Some(AlertSeverity::Critical);
                    true
                }
                Some(_) => {
                    let cooled_down = self
                        .last_notified_at
                        .map(|t| now.duration_since(t) >= cooldown)
                        .unwrap_or(true);
                    if cooled_down {
                        self.active_level = Some(level.clone());
                        true
                    } else {
                        false
                    }
                }
            };

            if should_notify {
                self.last_notified_at = Some(now);
                let emoji = match level {
                    AlertSeverity::Critical => "🔴",
                    AlertSeverity::Warning => "🟠",
                    _ => "ℹ️",
                };
                return Some(PendingNotification {
                    severity: level.clone(),
                    source: metric_name.to_string(),
                    title: format!("{emoji} {} {} ({:.1}%)", level.label(), metric_name, value),
                    message: format!(
                        "{metric_name} usage mencapai {value:.1}% (batas {}: {threshold:.1}%)",
                        level.label().to_lowercase()
                    ),
                    timestamp: now_str.to_string(),
                });
            }
            return None;
        }

        // Below warning threshold
        self.breach_streak = 0;
        self.last_value = value;

        if self.active_level.is_some() {
            let recovery_cutoff = (warning_threshold - HYSTERESIS_OFFSET).max(0.0);
            if value <= recovery_cutoff || warning_threshold <= HYSTERESIS_OFFSET {
                self.recovery_streak = self.recovery_streak.saturating_add(1);
                if self.recovery_streak >= 2 {
                    self.reset();
                    if notify_on_recovery {
                        return Some(PendingNotification {
                            severity: AlertSeverity::Resolved,
                            source: metric_name.to_string(),
                            title: format!("✅ RECOVERED {metric_name} ({value:.1}%)"),
                            message: format!(
                                "{metric_name} usage kembali normal di {value:.1}% (di bawah {warning_threshold:.1}%)"
                            ),
                            timestamp: now_str.to_string(),
                        });
                    }
                }
            }
        }

        None
    }

    fn as_active(&self, metric_name: &str) -> Option<ActiveMetricAlert> {
        let severity = self.active_level.clone()?;
        Some(ActiveMetricAlert {
            metric: metric_name.to_string(),
            severity,
            current_value: self.last_value,
            threshold: self.last_threshold,
            since: self.active_since.clone().unwrap_or_default(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct PendingNotification {
    severity: AlertSeverity,
    source: String,
    title: String,
    message: String,
    timestamp: String,
}

pub struct AlertManager {
    config: AlertConfig,
    cpu_tracker: MetricTracker,
    memory_tracker: MetricTracker,
    history: VecDeque<AlertEvent>,
    next_event_id: u64,
    hostname: String,
}

impl AlertManager {
    fn new() -> Self {
        Self {
            config: AlertConfig::load(),
            cpu_tracker: MetricTracker::default(),
            memory_tracker: MetricTracker::default(),
            history: VecDeque::with_capacity(MAX_HISTORY_LEN),
            next_event_id: 1,
            hostname: System::host_name().unwrap_or_else(|| "Unknown".into()),
        }
    }

    fn push_event(&mut self, notification: PendingNotification, delivery_status: String) {
        let event = AlertEvent {
            id: self.next_event_id,
            timestamp: notification.timestamp,
            severity: notification.severity,
            source: notification.source,
            title: notification.title,
            message: notification.message,
            delivery_status,
        };
        self.next_event_id += 1;
        self.history.push_front(event);
        while self.history.len() > MAX_HISTORY_LEN {
            self.history.pop_back();
        }
    }

    pub fn dashboard_state(&self, include_config: bool) -> AlertDashboardState {
        let mut active_alerts = Vec::new();
        if let Some(a) = self.cpu_tracker.as_active("CPU") {
            active_alerts.push(a);
        }
        if let Some(a) = self.memory_tracker.as_active("Memory") {
            active_alerts.push(a);
        }

        AlertDashboardState {
            enabled: self.config.enabled,
            any_channel_configured: self.config.any_channel_configured(),
            active_alerts,
            history: self.history.iter().cloned().collect(),
            config: if include_config {
                Some(self.config.to_view())
            } else {
                None
            },
        }
    }

    pub fn evaluate_sample(
        &mut self,
        cpu_usage: f32,
        memory_usage: f32,
        now: Instant,
        now_str: &str,
    ) -> (AlertConfig, String, Vec<PendingNotification>) {
        if !self.config.enabled {
            self.cpu_tracker.reset();
            self.memory_tracker.reset();
            return (self.config.clone(), self.hostname.clone(), Vec::new());
        }

        let cooldown = Duration::from_secs(self.config.cooldown_secs);
        let mut pending = Vec::new();

        if let Some(notif) = self.cpu_tracker.evaluate(
            "CPU",
            cpu_usage,
            self.config.cpu_warning_percent,
            self.config.cpu_critical_percent,
            self.config.consecutive_breaches,
            cooldown,
            self.config.notify_on_recovery,
            now,
            now_str,
        ) {
            pending.push(notif);
        }

        if let Some(notif) = self.memory_tracker.evaluate(
            "Memory",
            memory_usage,
            self.config.memory_warning_percent,
            self.config.memory_critical_percent,
            self.config.consecutive_breaches,
            cooldown,
            self.config.notify_on_recovery,
            now,
            now_str,
        ) {
            pending.push(notif);
        }

        (self.config.clone(), self.hostname.clone(), pending)
    }
}

static ALERT_MANAGER: OnceLock<Arc<RwLock<AlertManager>>> = OnceLock::new();
static MONITOR_STARTED: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_SENT: AtomicBool = AtomicBool::new(false);

pub fn manager() -> Arc<RwLock<AlertManager>> {
    ALERT_MANAGER
        .get_or_init(|| Arc::new(RwLock::new(AlertManager::new())))
        .clone()
}

fn current_timestamp() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn start_alert_monitor() {
    if MONITOR_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    let mgr = manager();

    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(err) => {
                tracing::error!("Failed to build alert monitor Tokio runtime: {}", err);
                return;
            }
        };

        rt.block_on(async move {
            let client = Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_else(|_| Client::new());

            let mut sys = System::new();
            sys.refresh_cpu_all();
            sys.refresh_memory();

            // Send startup notification if configured
            {
                let (cfg, host) = {
                    let guard = mgr.read().await;
                    (guard.config.clone(), guard.hostname.clone())
                };
                if cfg.enabled && cfg.notify_on_server_status {
                    let notif = PendingNotification {
                        severity: AlertSeverity::Info,
                        source: "Server".to_string(),
                        title: format!("🟢 Server Monitor Online ({host})"),
                        message: format!("Service monitoring berjalan di host {host}."),
                        timestamp: current_timestamp(),
                    };
                    let status = dispatch_webhooks(&client, &cfg, &host, &notif).await;
                    let mut guard = mgr.write().await;
                    guard.push_event(notif, status);
                }
            }

            loop {
                let interval_secs = {
                    let guard = mgr.read().await;
                    guard.config.check_interval_secs
                };

                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(interval_secs)) => {
                        sys.refresh_cpu_all();
                        sys.refresh_memory();

                        let cpu_usage = sys.global_cpu_usage();
                        let total_mem = sys.total_memory();
                        let used_mem = sys.used_memory();
                        let memory_usage = if total_mem > 0 {
                            (used_mem as f32 / total_mem as f32) * 100.0
                        } else {
                            0.0
                        };

                        let now = Instant::now();
                        let now_str = current_timestamp();
                        let (cfg, host, pending) = {
                            let mut guard = mgr.write().await;
                            guard.evaluate_sample(cpu_usage, memory_usage, now, &now_str)
                        };

                        for notif in pending {
                            let status = dispatch_webhooks(&client, &cfg, &host, &notif).await;
                            let mut guard = mgr.write().await;
                            guard.push_event(notif, status);
                        }
                    }
                    _ = wait_for_shutdown_signal() => {
                        send_shutdown_notification(&client, &mgr).await;
                        break;
                    }
                }
            }
        });
    });
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn send_shutdown_notification(client: &Client, mgr: &Arc<RwLock<AlertManager>>) {
    if SHUTDOWN_SENT.swap(true, Ordering::SeqCst) {
        return;
    }
    let (cfg, host) = {
        let guard = mgr.read().await;
        (guard.config.clone(), guard.hostname.clone())
    };
    if cfg.enabled && cfg.notify_on_server_status && cfg.any_channel_configured() {
        let notif = PendingNotification {
            severity: AlertSeverity::Critical,
            source: "Server".to_string(),
            title: format!("🔴 Server Monitor Offline ({host})"),
            message: format!("Service monitoring pada host {host} dihentikan (shutdown signal diterima)."),
            timestamp: current_timestamp(),
        };
        let status = dispatch_webhooks(client, &cfg, &host, &notif).await;
        let mut guard = mgr.write().await;
        guard.push_event(notif, status);
    }
}

pub async fn get_dashboard_state(include_config: bool) -> AlertDashboardState {
    let mgr = manager();
    let guard = mgr.read().await;
    guard.dashboard_state(include_config)
}

pub async fn update_config(update: AlertConfigUpdate) -> AlertDashboardState {
    let mgr = manager();
    let mut guard = mgr.write().await;
    guard.config.apply_update(update);
    guard.config.save();
    if !guard.config.enabled {
        guard.cpu_tracker.reset();
        guard.memory_tracker.reset();
    }
    guard.dashboard_state(true)
}

pub async fn clear_history() -> AlertDashboardState {
    let mgr = manager();
    let mut guard = mgr.write().await;
    guard.history.clear();
    guard.dashboard_state(true)
}

pub async fn send_test_alert() -> (AlertDashboardState, String) {
    let mgr = manager();
    let (cfg, host) = {
        let guard = mgr.read().await;
        (guard.config.clone(), guard.hostname.clone())
    };

    let notif = PendingNotification {
        severity: AlertSeverity::Info,
        source: "Test".to_string(),
        title: format!("🔔 Test Alert ({host})"),
        message: "Ini adalah test notifikasi dari Rust System Monitor. Konfigurasi webhook Anda berfungsi!".to_string(),
        timestamp: current_timestamp(),
    };

    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| Client::new());

    let status = dispatch_webhooks(&client, &cfg, &host, &notif).await;

    let mut guard = mgr.write().await;
    guard.push_event(notif, status.clone());
    (guard.dashboard_state(true), status)
}

async fn dispatch_webhooks(
    client: &Client,
    cfg: &AlertConfig,
    hostname: &str,
    notif: &PendingNotification,
) -> String {
    if !cfg.any_channel_configured() {
        return "Tidak ada webhook aktif (hanya log lokal)".to_string();
    }

    let mut sent = Vec::new();
    let mut failed = Vec::new();

    if cfg.has_telegram() {
        match send_telegram(client, &cfg.telegram_bot_token, &cfg.telegram_chat_id, hostname, notif).await {
            Ok(()) => sent.push("Telegram".to_string()),
            Err(e) => failed.push(format!("Telegram ({e})")),
        }
    }

    if cfg.has_discord() {
        match send_discord(client, &cfg.discord_webhook_url, hostname, notif).await {
            Ok(()) => sent.push("Discord".to_string()),
            Err(e) => failed.push(format!("Discord ({e})")),
        }
    }

    if cfg.has_slack() {
        match send_slack(client, &cfg.slack_webhook_url, hostname, notif).await {
            Ok(()) => sent.push("Slack".to_string()),
            Err(e) => failed.push(format!("Slack ({e})")),
        }
    }

    if cfg.has_custom() {
        match send_custom(client, &cfg.custom_webhook_url, hostname, notif).await {
            Ok(()) => sent.push("Custom".to_string()),
            Err(e) => failed.push(format!("Custom ({e})")),
        }
    }

    match (sent.is_empty(), failed.is_empty()) {
        (false, true) => format!("Terkirim: {}", sent.join(", ")),
        (false, false) => format!("Terkirim: {} | Gagal: {}", sent.join(", "), failed.join(", ")),
        (true, false) => format!("Gagal: {}", failed.join(", ")),
        (true, true) => "Tidak ada webhook aktif".to_string(),
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn send_telegram(
    client: &Client,
    token: &str,
    chat_id: &str,
    hostname: &str,
    notif: &PendingNotification,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{}/sendMessage", token.trim());
    let text = format!(
        "<b>{}</b>\nHost: <code>{}</code>\nSumber: <code>{}</code>\nWaktu: <code>{}</code>\n\n{}",
        escape_html(&notif.title),
        escape_html(hostname),
        escape_html(&notif.source),
        escape_html(&notif.timestamp),
        escape_html(&notif.message)
    );

    let payload = serde_json::json!({
        "chat_id": chat_id.trim(),
        "text": text,
        "parse_mode": "HTML",
        "disable_web_page_preview": true
    });

    let resp = client
        .post(&url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {code}: {body}"));
    }
    Ok(())
}

async fn send_discord(
    client: &Client,
    webhook_url: &str,
    hostname: &str,
    notif: &PendingNotification,
) -> Result<(), String> {
    let color: u32 = match notif.severity {
        AlertSeverity::Critical => 0xEF4444,
        AlertSeverity::Warning => 0xF59E0B,
        AlertSeverity::Resolved => 0x10B981,
        AlertSeverity::Info => 0x3B82F6,
    };

    let payload = serde_json::json!({
        "username": "Rust System Monitor",
        "embeds": [{
            "title": notif.title,
            "description": notif.message,
            "color": color,
            "fields": [
                { "name": "Host", "value": hostname, "inline": true },
                { "name": "Sumber", "value": notif.source, "inline": true },
                { "name": "Waktu", "value": notif.timestamp, "inline": true }
            ]
        }]
    });

    let resp = client
        .post(webhook_url.trim())
        .json(&payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {code}: {body}"));
    }
    Ok(())
}

async fn send_slack(
    client: &Client,
    webhook_url: &str,
    hostname: &str,
    notif: &PendingNotification,
) -> Result<(), String> {
    let color = match notif.severity {
        AlertSeverity::Critical => "#ef4444",
        AlertSeverity::Warning => "#f59e0b",
        AlertSeverity::Resolved => "#10b981",
        AlertSeverity::Info => "#3b82f6",
    };

    let payload = serde_json::json!({
        "text": format!("*{}* ({})", notif.title, hostname),
        "attachments": [{
            "color": color,
            "text": notif.message,
            "fields": [
                { "title": "Host", "value": hostname, "short": true },
                { "title": "Sumber", "value": notif.source, "short": true },
                { "title": "Waktu", "value": notif.timestamp, "short": true }
            ]
        }]
    });

    let resp = client
        .post(webhook_url.trim())
        .json(&payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {code}: {body}"));
    }
    Ok(())
}

async fn send_custom(
    client: &Client,
    webhook_url: &str,
    hostname: &str,
    notif: &PendingNotification,
) -> Result<(), String> {
    let payload = serde_json::json!({
        "event": "system_alert",
        "severity": notif.severity.label(),
        "source": notif.source,
        "title": notif.title,
        "message": notif.message,
        "hostname": hostname,
        "timestamp": notif.timestamp
    });

    let resp = client
        .post(webhook_url.trim())
        .json(&payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {code}: {body}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_consecutive_breach_and_recovery_hysteresis() {
        let mut tracker = MetricTracker::default();
        let start = Instant::now();
        let cooldown = Duration::from_secs(300);

        // Single spike does not trigger when consecutive_required = 3
        assert!(tracker
            .evaluate("CPU", 80.0, 70.0, 90.0, 3, cooldown, true, start, "t1")
            .is_none());
        assert!(tracker
            .evaluate("CPU", 82.0, 70.0, 90.0, 3, cooldown, true, start, "t2")
            .is_none());

        // 3rd consecutive breach triggers WARNING
        let alert = tracker
            .evaluate("CPU", 85.0, 70.0, 90.0, 3, cooldown, true, start, "t3")
            .expect("should trigger warning");
        assert_eq!(alert.severity, AlertSeverity::Warning);

        // Cooldown prevents duplicate notification on 4th sample at same level
        assert!(tracker
            .evaluate(
                "CPU",
                86.0,
                70.0,
                90.0,
                3,
                cooldown,
                true,
                start + Duration::from_secs(10),
                "t4"
            )
            .is_none());

        // Escalation to CRITICAL bypasses cooldown
        let esc = tracker
            .evaluate(
                "CPU",
                95.0,
                70.0,
                90.0,
                3,
                cooldown,
                true,
                start + Duration::from_secs(20),
                "t5",
            )
            .expect("should escalate to critical");
        assert_eq!(esc.severity, AlertSeverity::Critical);

        // Dip to 68% is within hysteresis (70 - 5 = 65), so it should NOT recover yet
        assert!(tracker
            .evaluate(
                "CPU",
                68.0,
                70.0,
                90.0,
                3,
                cooldown,
                true,
                start + Duration::from_secs(30),
                "t6",
            )
            .is_none());
        assert!(tracker.as_active("CPU").is_some());

        // Two consecutive samples <= 65% trigger recovery
        assert!(tracker
            .evaluate(
                "CPU",
                60.0,
                70.0,
                90.0,
                3,
                cooldown,
                true,
                start + Duration::from_secs(35),
                "t7",
            )
            .is_none());
        let resolved = tracker
            .evaluate(
                "CPU",
                55.0,
                70.0,
                90.0,
                3,
                cooldown,
                true,
                start + Duration::from_secs(40),
                "t8",
            )
            .expect("should resolve");
        assert_eq!(resolved.severity, AlertSeverity::Resolved);
        assert!(tracker.as_active("CPU").is_none());
    }

    #[test]
    fn test_config_masking_and_partial_update() {
        let mut cfg = AlertConfig::default();
        cfg.telegram_bot_token = "123456789:ABCDEFabcdef".to_string();
        cfg.telegram_chat_id = "-100123456".to_string();
        cfg.discord_webhook_url = "https://discord.com/api/webhooks/123/secret".to_string();

        let view = cfg.to_view();
        assert!(view.telegram_configured);
        assert!(!view.telegram_bot_token_masked.contains("ABCDEF"));
        assert!(view.discord_configured);

        // Blank token keeps existing token
        cfg.apply_update(AlertConfigUpdate {
            enabled: true,
            check_interval_secs: 10,
            consecutive_breaches: 2,
            cooldown_secs: 120,
            cpu_warning_percent: 75.0,
            cpu_critical_percent: 92.0,
            memory_warning_percent: 80.0,
            memory_critical_percent: 95.0,
            notify_on_recovery: true,
            notify_on_server_status: true,
            telegram_bot_token: "".to_string(),
            telegram_chat_id: "-100999".to_string(),
            clear_telegram: false,
            discord_webhook_url: "".to_string(),
            clear_discord: true,
            slack_webhook_url: "".to_string(),
            clear_slack: false,
            custom_webhook_url: "".to_string(),
            clear_custom: false,
        });

        assert_eq!(cfg.telegram_bot_token, "123456789:ABCDEFabcdef");
        assert_eq!(cfg.telegram_chat_id, "-100999");
        assert!(cfg.discord_webhook_url.is_empty());
    }
}
