#![allow(non_snake_case)]

use dioxus::prelude::*;

#[cfg(not(target_arch = "wasm32"))]
mod alerts;
mod models;

use models::*;

// ============================================================================
// Server Functions — only the body runs on the server (native target)
// ============================================================================

#[server]
async fn get_system_metrics() -> Result<SystemMetrics, ServerFnError> {
    use std::time::Duration;
    use sysinfo::{Networks, System};

    // Refresh networks and CPU
    let mut networks = Networks::new_with_refreshed_list();
    let mut sys = System::new_all();
    sys.refresh_cpu_all();
    tokio::time::sleep(Duration::from_millis(200)).await;
    sys.refresh_all();
    networks.refresh(true);

    // ── CPU ──────────────────────────────────────────────────────────────
    let cpus = sys.cpus();
    let cpu = CpuMetrics {
        name: cpus
            .first()
            .map(|c| c.brand().to_string())
            .unwrap_or_else(|| "Unknown".into()),
        core_count: cpus.len(),
        total_usage: sys.global_cpu_usage(),
        per_core_usage: cpus.iter().map(|c| c.cpu_usage()).collect(),
        frequency_mhz: cpus.first().map(|c| c.frequency()).unwrap_or(0),
    };

    // ── Memory ──────────────────────────────────────────────────────────
    let total_mem = sys.total_memory();
    let used_mem = sys.used_memory();
    let swap_total = sys.total_swap();
    let swap_used = sys.used_swap();

    let memory = MemoryMetrics {
        total_bytes: total_mem,
        used_bytes: used_mem,
        available_bytes: sys.available_memory(),
        usage_percent: if total_mem > 0 {
            (used_mem as f32 / total_mem as f32) * 100.0
        } else {
            0.0
        },
        swap_total_bytes: swap_total,
        swap_used_bytes: swap_used,
        swap_usage_percent: if swap_total > 0 {
            (swap_used as f32 / swap_total as f32) * 100.0
        } else {
            0.0
        },
    };

    // ── Network ─────────────────────────────────────────────────────────
    let mut total_rx_speed: u64 = 0;
    let mut total_tx_speed: u64 = 0;
    let mut total_rx: u64 = 0;
    let mut total_tx: u64 = 0;
    let mut interfaces = Vec::new();

    for (name, data) in &networks {
        let rx_speed = data.received().saturating_mul(5);
        let tx_speed = data.transmitted().saturating_mul(5);
        let rx_tot = data.total_received();
        let tx_tot = data.total_transmitted();

        total_rx_speed = total_rx_speed.saturating_add(rx_speed);
        total_tx_speed = total_tx_speed.saturating_add(tx_speed);
        total_rx = total_rx.saturating_add(rx_tot);
        total_tx = total_tx.saturating_add(tx_tot);

        interfaces.push(NetworkInterface {
            name: name.clone(),
            rx_bytes_per_sec: rx_speed,
            tx_bytes_per_sec: tx_speed,
            total_rx_bytes: rx_tot,
            total_tx_bytes: tx_tot,
        });
    }

    // Sort active interfaces first, put loopback last
    interfaces.sort_by(|a, b| {
        let a_lo = a.name.starts_with("lo");
        let b_lo = b.name.starts_with("lo");
        match (a_lo, b_lo) {
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => (b.rx_bytes_per_sec + b.tx_bytes_per_sec)
                .cmp(&(a.rx_bytes_per_sec + a.tx_bytes_per_sec)),
        }
    });

    let network = NetworkMetrics {
        rx_bytes_per_sec: total_rx_speed,
        tx_bytes_per_sec: total_tx_speed,
        total_rx_bytes: total_rx,
        total_tx_bytes: total_tx,
        interfaces,
    };

    let alerts_state = alerts::get_dashboard_state(false).await;

    Ok(SystemMetrics {
        hostname: System::host_name().unwrap_or_else(|| "Unknown".into()),
        os_name: System::name().unwrap_or_else(|| "Unknown".into()),
        kernel_version: System::kernel_version().unwrap_or_else(|| "Unknown".into()),
        uptime_secs: System::uptime(),
        cpu,
        memory,
        network,
        alerts: alerts_state,
    })
}

#[server]
async fn get_alert_config_state() -> Result<AlertDashboardState, ServerFnError> {
    Ok(alerts::get_dashboard_state(true).await)
}

#[server]
async fn save_alert_config(update: AlertConfigUpdate) -> Result<AlertDashboardState, ServerFnError> {
    Ok(alerts::update_config(update).await)
}

#[server]
async fn send_test_alert_rpc() -> Result<(AlertDashboardState, String), ServerFnError> {
    Ok(alerts::send_test_alert().await)
}

#[server]
async fn clear_alert_history_rpc() -> Result<AlertDashboardState, ServerFnError> {
    Ok(alerts::clear_history().await)
}

// ============================================================================
// Entry Point
// ============================================================================

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    alerts::start_alert_monitor();

    launch(App);
}

// ============================================================================
// Platform-agnostic async sleep
// ============================================================================

async fn async_sleep(ms: u32) {
    #[cfg(target_arch = "wasm32")]
    {
        gloo_timers::future::TimeoutFuture::new(ms).await;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        tokio::time::sleep(std::time::Duration::from_millis(ms as u64)).await;
    }
}

// ============================================================================
// Root Component
// ============================================================================

#[component]
fn App() -> Element {
    let mut metrics = use_signal(|| None::<SystemMetrics>);
    let mut connected = use_signal(|| true);
    let mut offline_failures = use_signal(|| 0u32);
    let mut alert_override = use_signal(|| None::<AlertDashboardState>);

    // Poll the server for fresh metrics every 2 s
    use_coroutine(move |_rx: UnboundedReceiver<()>| async move {
        loop {
            match get_system_metrics().await {
                Ok(data) => {
                    metrics.set(Some(data));
                    connected.set(true);
                    offline_failures.set(0);
                }
                Err(_) => {
                    connected.set(false);
                    offline_failures.set(offline_failures().saturating_add(1));
                }
            }
            async_sleep(2000).await;
        }
    });

    let current_alerts = alert_override().or_else(|| metrics().map(|m| m.alerts));

    rsx! {
        document::Stylesheet { href: asset!("/assets/main.css") }
        document::Link {
            rel: "icon",
            href: "data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 viewBox=%220 0 100 100%22><text y=%22.9em%22 font-size=%2290%22>🖥️</text></svg>"
        }

        div { class: "dashboard",
            // ── Header ──────────────────────────────────────────────────
            header { class: "header",
                div { class: "header-content",
                    h1 { "🖥️ System Monitor" }
                    p { class: "subtitle", "Real-time resource monitoring & alerting" }
                }
                div {
                    class: if connected() { "status-badge live" } else { "status-badge offline" },
                    div { class: "pulse-dot" }
                    span { if connected() { "Live" } else { "Offline" } }
                }
            }

            // ── Alert Banners (Offline + Active Metric Alerts) ──────────
            AlertBanners {
                connected: connected(),
                offline_failures: offline_failures(),
                active_alerts: current_alerts.as_ref().map(|a| a.active_alerts.clone()).unwrap_or_default(),
            }

            // ── Body ────────────────────────────────────────────────────
            match metrics() {
                Some(m) => {
                    let display_alerts = alert_override().unwrap_or_else(|| m.alerts.clone());
                    rsx! {
                        SystemInfoBar { metrics: m.clone() }
                        div { class: "metrics-grid",
                            CpuCard { cpu: m.cpu.clone() }
                            MemoryCard { memory: m.memory.clone() }
                        }
                        div { class: "metrics-grid single",
                            NetworkCard { network: m.network.clone() }
                        }
                        AlertsPanel {
                            live_state: display_alerts,
                            on_state_updated: move |new_state: AlertDashboardState| {
                                alert_override.set(Some(new_state));
                            }
                        }
                    }
                },
                None => rsx! {
                    div { class: "loading",
                        div { class: "spinner" }
                        p { "Loading system metrics…" }
                    }
                },
            }

            // ── Footer ─────────────────────────────────────────────────
            footer { class: "footer",
                p { "System Monitor • Built with Rust + Dioxus • Running in Docker 🐳" }
            }
        }
    }
}

// ============================================================================
// Alert Banners
// ============================================================================

#[component]
fn AlertBanners(
    connected: bool,
    offline_failures: u32,
    active_alerts: Vec<ActiveMetricAlert>,
) -> Element {
    if connected && active_alerts.is_empty() {
        return rsx! {};
    }

    rsx! {
        div { class: "alert-banners",
            if !connected {
                div { class: "alert-banner critical",
                    div { class: "alert-banner-icon", "🚨" }
                    div { class: "alert-banner-body",
                        strong { "SERVER OFFLINE — Koneksi Terputus" }
                        p {
                            "Gagal mengambil metrik dari server ({offline_failures}x percobaan, ~{offline_failures * 2} detik). Mencoba menghubungkan kembali secara otomatis…"
                        }
                    }
                }
            }
            for alert in active_alerts.iter() {
                div {
                    class: if alert.severity == AlertSeverity::Critical { "alert-banner critical" } else { "alert-banner warning" },
                    div { class: "alert-banner-icon",
                        if alert.severity == AlertSeverity::Critical { "🔴" } else { "🟠" }
                    }
                    div { class: "alert-banner-body",
                        strong {
                            "{alert.severity.label()} — {alert.metric} Usage Tinggi ({alert.current_value:.1}%)"
                        }
                        p {
                            "Melewati batas {alert.threshold:.1}% sejak {alert.since}"
                        }
                    }
                }
            }
        }
    }
}

// ============================================================================
// Alerts & Webhook Panel
// ============================================================================

#[component]
fn AlertsPanel(
    live_state: AlertDashboardState,
    on_state_updated: EventHandler<AlertDashboardState>,
) -> Element {
    let mut show_settings = use_signal(|| false);
    let mut loading_config = use_signal(|| false);
    let mut saving = use_signal(|| false);
    let mut testing = use_signal(|| false);
    let mut feedback = use_signal(|| None::<(bool, String)>);

    // Form fields
    let mut enabled = use_signal(|| true);
    let mut check_interval = use_signal(|| "5".to_string());
    let mut consecutive_breaches = use_signal(|| "3".to_string());
    let mut cooldown_secs = use_signal(|| "300".to_string());
    let mut cpu_warn = use_signal(|| "70".to_string());
    let mut cpu_crit = use_signal(|| "90".to_string());
    let mut mem_warn = use_signal(|| "75".to_string());
    let mut mem_crit = use_signal(|| "90".to_string());
    let mut notify_recovery = use_signal(|| true);
    let mut notify_server_status = use_signal(|| true);

    let mut telegram_token = use_signal(String::new);
    let mut telegram_chat_id = use_signal(String::new);
    let mut clear_telegram = use_signal(|| false);
    let mut telegram_masked = use_signal(String::new);
    let mut telegram_configured = use_signal(|| false);

    let mut discord_url = use_signal(String::new);
    let mut clear_discord = use_signal(|| false);
    let mut discord_masked = use_signal(String::new);
    let mut discord_configured = use_signal(|| false);

    let mut slack_url = use_signal(String::new);
    let mut clear_slack = use_signal(|| false);
    let mut slack_masked = use_signal(String::new);
    let mut slack_configured = use_signal(|| false);

    let mut custom_url = use_signal(String::new);
    let mut clear_custom = use_signal(|| false);
    let mut custom_masked = use_signal(String::new);
    let mut custom_configured = use_signal(|| false);

    let mut sync_from_view = move |cfg: AlertConfigView| {
        enabled.set(cfg.enabled);
        check_interval.set(cfg.check_interval_secs.to_string());
        consecutive_breaches.set(cfg.consecutive_breaches.to_string());
        cooldown_secs.set(cfg.cooldown_secs.to_string());
        cpu_warn.set(format!("{:.0}", cfg.cpu_warning_percent));
        cpu_crit.set(format!("{:.0}", cfg.cpu_critical_percent));
        mem_warn.set(format!("{:.0}", cfg.memory_warning_percent));
        mem_crit.set(format!("{:.0}", cfg.memory_critical_percent));
        notify_recovery.set(cfg.notify_on_recovery);
        notify_server_status.set(cfg.notify_on_server_status);

        telegram_token.set(String::new());
        telegram_chat_id.set(cfg.telegram_chat_id);
        clear_telegram.set(false);
        telegram_masked.set(cfg.telegram_bot_token_masked);
        telegram_configured.set(cfg.telegram_configured);

        discord_url.set(String::new());
        clear_discord.set(false);
        discord_masked.set(cfg.discord_webhook_masked);
        discord_configured.set(cfg.discord_configured);

        slack_url.set(String::new());
        clear_slack.set(false);
        slack_masked.set(cfg.slack_webhook_masked);
        slack_configured.set(cfg.slack_configured);

        custom_url.set(String::new());
        clear_custom.set(false);
        custom_masked.set(cfg.custom_webhook_masked);
        custom_configured.set(cfg.custom_webhook_configured);
    };

    let toggle_settings = move |_| {
        let next = !show_settings();
        show_settings.set(next);
        if next {
            loading_config.set(true);
            spawn(async move {
                match get_alert_config_state().await {
                    Ok(state) => {
                        if let Some(cfg) = state.config.clone() {
                            sync_from_view(cfg);
                        }
                        on_state_updated.call(state);
                    }
                    Err(e) => {
                        feedback.set(Some((false, format!("Gagal memuat konfigurasi: {e}"))));
                    }
                }
                loading_config.set(false);
            });
        }
    };

    let trigger_test = move |_| {
        if testing() {
            return;
        }
        testing.set(true);
        feedback.set(None);
        spawn(async move {
            match send_test_alert_rpc().await {
                Ok((state, status)) => {
                    let is_ok = !status.starts_with("Gagal");
                    feedback.set(Some((is_ok, format!("Test Alert: {status}"))));
                    on_state_updated.call(state);
                }
                Err(e) => {
                    feedback.set(Some((false, format!("Gagal mengirim test alert: {e}"))));
                }
            }
            testing.set(false);
        });
    };

    let trigger_clear_history = move |_| {
        spawn(async move {
            if let Ok(state) = clear_alert_history_rpc().await {
                on_state_updated.call(state);
            }
        });
    };

    let submit_config = move |_| {
        if saving() {
            return;
        }
        saving.set(true);
        feedback.set(None);

        let update = AlertConfigUpdate {
            enabled: enabled(),
            check_interval_secs: check_interval().trim().parse().unwrap_or(5),
            consecutive_breaches: consecutive_breaches().trim().parse().unwrap_or(3),
            cooldown_secs: cooldown_secs().trim().parse().unwrap_or(300),
            cpu_warning_percent: cpu_warn().trim().parse().unwrap_or(70.0),
            cpu_critical_percent: cpu_crit().trim().parse().unwrap_or(90.0),
            memory_warning_percent: mem_warn().trim().parse().unwrap_or(75.0),
            memory_critical_percent: mem_crit().trim().parse().unwrap_or(90.0),
            notify_on_recovery: notify_recovery(),
            notify_on_server_status: notify_server_status(),
            telegram_bot_token: telegram_token(),
            telegram_chat_id: telegram_chat_id(),
            clear_telegram: clear_telegram(),
            discord_webhook_url: discord_url(),
            clear_discord: clear_discord(),
            slack_webhook_url: slack_url(),
            clear_slack: clear_slack(),
            custom_webhook_url: custom_url(),
            clear_custom: clear_custom(),
        };

        spawn(async move {
            match save_alert_config(update).await {
                Ok(state) => {
                    if let Some(cfg) = state.config.clone() {
                        sync_from_view(cfg);
                    }
                    feedback.set(Some((true, "Konfigurasi alert berhasil disimpan dan langsung aktif!".to_string())));
                    on_state_updated.call(state);
                }
                Err(e) => {
                    feedback.set(Some((false, format!("Gagal menyimpan konfigurasi: {e}"))));
                }
            }
            saving.set(false);
        });
    };

    rsx! {
        div { class: "card metric-card alerts-card",
            div { class: "card-header alerts-header",
                div { class: "alerts-title-group",
                    h2 { "🔔 Alerting & Webhooks" }
                    span {
                        class: if live_state.enabled { "badge normal" } else { "badge critical" },
                        if live_state.enabled { "Aktif" } else { "Nonaktif" }
                    }
                    span {
                        class: if live_state.any_channel_configured { "badge info-badge" } else { "badge warning" },
                        if live_state.any_channel_configured { "Webhook Siap" } else { "Hanya Log Lokal" }
                    }
                }
                div { class: "alerts-actions",
                    button {
                        class: "btn btn-secondary",
                        disabled: testing(),
                        onclick: trigger_test,
                        if testing() { "Mengirim..." } else { "🧪 Test Alert" }
                    }
                    button {
                        class: "btn btn-primary",
                        onclick: toggle_settings,
                        if show_settings() { "✖ Tutup Pengaturan" } else { "⚙️ Pengaturan Alert" }
                    }
                }
            }

            if let Some((ok, msg)) = feedback() {
                div {
                    class: if ok { "feedback-box ok" } else { "feedback-box err" },
                    "{msg}"
                }
            }

            if show_settings() {
                div { class: "alert-settings-panel",
                    if loading_config() {
                        p { class: "metric-detail", "Memuat konfigurasi…" }
                    } else {
                        div { class: "settings-row-switches",
                            label { class: "switch-item",
                                input {
                                    r#type: "checkbox",
                                    checked: enabled(),
                                    onchange: move |e| enabled.set(e.checked()),
                                }
                                span { "Aktifkan Background Alert Monitor" }
                            }
                            label { class: "switch-item",
                                input {
                                    r#type: "checkbox",
                                    checked: notify_recovery(),
                                    onchange: move |e| notify_recovery.set(e.checked()),
                                }
                                span { "Notifikasi Saat Pulih (Resolved)" }
                            }
                            label { class: "switch-item",
                                input {
                                    r#type: "checkbox",
                                    checked: notify_server_status(),
                                    onchange: move |e| notify_server_status.set(e.checked()),
                                }
                                span { "Notifikasi Server Start / Stop" }
                            }
                        }

                        h3 { class: "section-title", "Threshold Metrik & Anti-Spam" }
                        div { class: "settings-grid",
                            div { class: "form-field",
                                label { "CPU Warning (%)" }
                                input {
                                    r#type: "number",
                                    min: "1",
                                    max: "100",
                                    value: "{cpu_warn}",
                                    oninput: move |e| cpu_warn.set(e.value()),
                                }
                            }
                            div { class: "form-field",
                                label { "CPU Critical (%)" }
                                input {
                                    r#type: "number",
                                    min: "1",
                                    max: "100",
                                    value: "{cpu_crit}",
                                    oninput: move |e| cpu_crit.set(e.value()),
                                }
                            }
                            div { class: "form-field",
                                label { "Memory Warning (%)" }
                                input {
                                    r#type: "number",
                                    min: "1",
                                    max: "100",
                                    value: "{mem_warn}",
                                    oninput: move |e| mem_warn.set(e.value()),
                                }
                            }
                            div { class: "form-field",
                                label { "Memory Critical (%)" }
                                input {
                                    r#type: "number",
                                    min: "1",
                                    max: "100",
                                    value: "{mem_crit}",
                                    oninput: move |e| mem_crit.set(e.value()),
                                }
                            }
                            div { class: "form-field",
                                label { "Interval Cek (detik)" }
                                input {
                                    r#type: "number",
                                    min: "2",
                                    max: "3600",
                                    value: "{check_interval}",
                                    oninput: move |e| check_interval.set(e.value()),
                                }
                            }
                            div { class: "form-field",
                                label { "Sampel Berturut-turut" }
                                input {
                                    r#type: "number",
                                    min: "1",
                                    max: "60",
                                    value: "{consecutive_breaches}",
                                    oninput: move |e| consecutive_breaches.set(e.value()),
                                }
                            }
                            div { class: "form-field",
                                label { "Cooldown Alert (detik)" }
                                input {
                                    r#type: "number",
                                    min: "10",
                                    max: "86400",
                                    value: "{cooldown_secs}",
                                    oninput: move |e| cooldown_secs.set(e.value()),
                                }
                            }
                        }

                        h3 { class: "section-title", "Channel Webhook Eksternal" }
                        div { class: "webhook-grid",
                            // Telegram
                            div { class: "webhook-box",
                                div { class: "webhook-box-head",
                                    strong { "✈️ Telegram Bot" }
                                    if telegram_configured() && !clear_telegram() {
                                        div { class: "webhook-status-right",
                                            span { class: "badge normal", "Tersimpan ({telegram_masked()})" }
                                            button {
                                                class: "btn-link-danger",
                                                onclick: move |_| clear_telegram.set(true),
                                                "Hapus"
                                            }
                                        }
                                    } else if clear_telegram() {
                                        span { class: "badge critical", "Akan dihapus saat simpan" }
                                    }
                                }
                                div { class: "webhook-inputs",
                                    div { class: "form-field",
                                        label { "Bot Token" }
                                        input {
                                            r#type: "password",
                                            placeholder: if telegram_configured() && !clear_telegram() {
                                                "Kosongkan untuk mempertahankan token"
                                            } else {
                                                "123456789:ABCdefGHIjklMNO..."
                                            },
                                            value: "{telegram_token}",
                                            oninput: move |e| {
                                                clear_telegram.set(false);
                                                telegram_token.set(e.value());
                                            },
                                        }
                                    }
                                    div { class: "form-field",
                                        label { "Chat ID" }
                                        input {
                                            r#type: "text",
                                            placeholder: "-1001234567890 atau ID user",
                                            value: "{telegram_chat_id}",
                                            oninput: move |e| {
                                                clear_telegram.set(false);
                                                telegram_chat_id.set(e.value());
                                            },
                                        }
                                    }
                                }
                            }

                            // Discord
                            div { class: "webhook-box",
                                div { class: "webhook-box-head",
                                    strong { "💬 Discord Webhook" }
                                    if discord_configured() && !clear_discord() {
                                        div { class: "webhook-status-right",
                                            span { class: "badge normal", "Tersimpan ({discord_masked()})" }
                                            button {
                                                class: "btn-link-danger",
                                                onclick: move |_| clear_discord.set(true),
                                                "Hapus"
                                            }
                                        }
                                    } else if clear_discord() {
                                        span { class: "badge critical", "Akan dihapus saat simpan" }
                                    }
                                }
                                div { class: "form-field",
                                    label { "Webhook URL" }
                                    input {
                                        r#type: "password",
                                        placeholder: if discord_configured() && !clear_discord() {
                                            "Kosongkan untuk mempertahankan URL"
                                        } else {
                                            "https://discord.com/api/webhooks/..."
                                        },
                                        value: "{discord_url}",
                                        oninput: move |e| {
                                            clear_discord.set(false);
                                            discord_url.set(e.value());
                                        },
                                    }
                                }
                            }

                            // Slack
                            div { class: "webhook-box",
                                div { class: "webhook-box-head",
                                    strong { "📢 Slack Webhook" }
                                    if slack_configured() && !clear_slack() {
                                        div { class: "webhook-status-right",
                                            span { class: "badge normal", "Tersimpan ({slack_masked()})" }
                                            button {
                                                class: "btn-link-danger",
                                                onclick: move |_| clear_slack.set(true),
                                                "Hapus"
                                            }
                                        }
                                    } else if clear_slack() {
                                        span { class: "badge critical", "Akan dihapus saat simpan" }
                                    }
                                }
                                div { class: "form-field",
                                    label { "Webhook URL" }
                                    input {
                                        r#type: "password",
                                        placeholder: if slack_configured() && !clear_slack() {
                                            "Kosongkan untuk mempertahankan URL"
                                        } else {
                                            "https://hooks.slack.com/services/..."
                                        },
                                        value: "{slack_url}",
                                        oninput: move |e| {
                                            clear_slack.set(false);
                                            slack_url.set(e.value());
                                        },
                                    }
                                }
                            }

                            // Custom JSON Webhook
                            div { class: "webhook-box",
                                div { class: "webhook-box-head",
                                    strong { "🔗 Custom JSON Webhook" }
                                    if custom_configured() && !clear_custom() {
                                        div { class: "webhook-status-right",
                                            span { class: "badge normal", "Tersimpan ({custom_masked()})" }
                                            button {
                                                class: "btn-link-danger",
                                                onclick: move |_| clear_custom.set(true),
                                                "Hapus"
                                            }
                                        }
                                    } else if clear_custom() {
                                        span { class: "badge critical", "Akan dihapus saat simpan" }
                                    }
                                }
                                div { class: "form-field",
                                    label { "Endpoint URL (POST JSON)" }
                                    input {
                                        r#type: "password",
                                        placeholder: if custom_configured() && !clear_custom() {
                                            "Kosongkan untuk mempertahankan URL"
                                        } else {
                                            "https://example.com/api/alert"
                                        },
                                        value: "{custom_url}",
                                        oninput: move |e| {
                                            clear_custom.set(false);
                                            custom_url.set(e.value());
                                        },
                                    }
                                }
                            }
                        }

                        div { class: "settings-footer",
                            button {
                                class: "btn btn-primary",
                                disabled: saving(),
                                onclick: submit_config,
                                if saving() { "Menyimpan..." } else { "💾 Simpan Konfigurasi" }
                            }
                        }
                    }
                }
            }

            // ── Alert History ───────────────────────────────────────────
            div { class: "history-header",
                h3 { class: "section-title", "Riwayat Alert ({live_state.history.len()})" }
                if !live_state.history.is_empty() {
                    button {
                        class: "btn-link-muted",
                        onclick: trigger_clear_history,
                        "🗑️ Bersihkan Log"
                    }
                }
            }

            if live_state.history.is_empty() {
                p { class: "metric-detail", "Belum ada riwayat alert. Sistem berjalan normal." }
            } else {
                div { class: "alert-history-list",
                    for ev in live_state.history.iter().take(20) {
                        div { class: "alert-history-item",
                            div { class: "alert-history-head",
                                div { class: "alert-history-title",
                                    span { class: "badge {ev.severity.css_class()}", "{ev.severity.label()}" }
                                    strong { "{ev.title}" }
                                }
                                span { class: "alert-history-time", "{ev.timestamp}" }
                            }
                            p { class: "alert-history-msg", "{ev.message}" }
                            span { class: "alert-history-delivery", "Status: {ev.delivery_status}" }
                        }
                    }
                }
            }
        }
    }
}

// ============================================================================
// System Info Bar
// ============================================================================

#[component]
fn SystemInfoBar(metrics: SystemMetrics) -> Element {
    let uptime = format_uptime(metrics.uptime_secs);

    rsx! {
        div { class: "card info-bar",
            InfoChip { icon: "🏠", label: "Host",   value: metrics.hostname }
            InfoChip { icon: "🐧", label: "OS",     value: metrics.os_name }
            InfoChip { icon: "⚙️",  label: "Kernel", value: metrics.kernel_version }
            InfoChip { icon: "⏱️",  label: "Uptime", value: uptime }
        }
    }
}

#[component]
fn InfoChip(icon: String, label: String, value: String) -> Element {
    rsx! {
        div { class: "info-chip",
            span { class: "chip-icon", "{icon}" }
            div { class: "chip-text",
                span { class: "chip-label", "{label}" }
                span { class: "chip-value", "{value}" }
            }
        }
    }
}

// ============================================================================
// CPU Card
// ============================================================================

#[component]
fn CpuCard(cpu: CpuMetrics) -> Element {
    let cls = color_class(cpu.total_usage);

    rsx! {
        div { class: "card metric-card",
            div { class: "card-header",
                h2 { "🔲 CPU" }
                span { class: "badge {cls}", "{cpu.total_usage:.1}%" }
            }
            p { class: "metric-subtitle", "{cpu.name}" }
            p { class: "metric-detail", "{cpu.core_count} cores · {cpu.frequency_mhz} MHz" }

            div { class: "gauge-row",
                RingGauge { value: cpu.total_usage, label: "Total".to_string() }
            }

            h3 { class: "section-title", "Per-Core Usage" }
            div { class: "core-grid",
                for (i, usage) in cpu.per_core_usage.iter().enumerate() {
                    CoreBar { index: i, usage: *usage }
                }
            }
        }
    }
}

#[component]
fn CoreBar(index: usize, usage: f32) -> Element {
    let cls = color_class(usage);
    rsx! {
        div { class: "core-item",
            div { class: "core-head",
                span { class: "core-label", "C{index}" }
                span { class: "core-pct {cls}", "{usage:.0}%" }
            }
            div { class: "progress-bar",
                div { class: "progress-fill {cls}", style: "width:{usage}%" }
            }
        }
    }
}

// ============================================================================
// Memory Card
// ============================================================================

#[component]
fn MemoryCard(memory: MemoryMetrics) -> Element {
    let cls = color_class(memory.usage_percent);
    let used = gb(memory.used_bytes);
    let avail = gb(memory.available_bytes);
    let total = gb(memory.total_bytes);
    let sw_used = gb(memory.swap_used_bytes);
    let sw_total = gb(memory.swap_total_bytes);
    let sw_cls = color_class(memory.swap_usage_percent);

    rsx! {
        div { class: "card metric-card",
            div { class: "card-header",
                h2 { "💾 Memory" }
                span { class: "badge {cls}", "{memory.usage_percent:.1}%" }
            }

            div { class: "gauge-row",
                RingGauge { value: memory.usage_percent, label: "RAM".to_string() }
            }

            div { class: "detail-list",
                DetailRow { label: "Used".to_string(),      value: format!("{used:.2} GB") }
                DetailRow { label: "Available".to_string(),  value: format!("{avail:.2} GB") }
                DetailRow { label: "Total".to_string(),      value: format!("{total:.2} GB") }
            }

            if memory.swap_total_bytes > 0 {
                h3 { class: "section-title", "Swap" }
                div { class: "progress-bar large",
                    div { class: "progress-fill {sw_cls}", style: "width:{memory.swap_usage_percent}%" }
                }
                p { class: "swap-text",
                    "{sw_used:.2} / {sw_total:.2} GB ({memory.swap_usage_percent:.1}%)"
                }
            }
        }
    }
}

// ============================================================================
// Network Card
// ============================================================================

#[component]
fn NetworkCard(network: NetworkMetrics) -> Element {
    let down_speed = format_speed(network.rx_bytes_per_sec);
    let up_speed = format_speed(network.tx_bytes_per_sec);
    let total_down = format_bytes(network.total_rx_bytes);
    let total_up = format_bytes(network.total_tx_bytes);

    rsx! {
        div { class: "card metric-card network-card",
            div { class: "card-header",
                h2 { "🌐 Network" }
                div { class: "net-badges",
                    span { class: "badge normal", "⬇ {down_speed}" }
                    span { class: "badge warning", "⬆ {up_speed}" }
                }
            }
            p { class: "metric-subtitle", "Total: ⬇ {total_down} · ⬆ {total_up}" }

            div { class: "net-interface-list",
                for iface in network.interfaces.iter() {
                    div { class: "net-interface-item",
                        div { class: "net-iface-head",
                            span { class: "net-iface-name", "🔌 {iface.name}" }
                            span { class: "net-iface-speed", "⬇ {format_speed(iface.rx_bytes_per_sec)} · ⬆ {format_speed(iface.tx_bytes_per_sec)}" }
                        }
                        div { class: "net-iface-totals",
                            span { "Cumulative: ⬇ {format_bytes(iface.total_rx_bytes)} / ⬆ {format_bytes(iface.total_tx_bytes)}" }
                        }
                    }
                }
            }
        }
    }
}

// ============================================================================
// Shared UI Components
// ============================================================================

/// CSS conic-gradient ring gauge (no SVG needed).
#[component]
fn RingGauge(value: f32, label: String) -> Element {
    let v = value.clamp(0.0, 100.0);
    let deg = (v / 100.0) * 360.0;
    let cls = color_class(v);

    rsx! {
        div { class: "ring-gauge",
            div {
                class: "ring-outer {cls}",
                style: "background:conic-gradient(var(--gauge-color) {deg}deg, var(--gauge-track) {deg}deg)",
                div { class: "ring-inner",
                    span { class: "ring-value", "{v:.1}" }
                    span { class: "ring-unit", "%" }
                }
            }
            span { class: "ring-label", "{label}" }
        }
    }
}

#[component]
fn DetailRow(label: String, value: String) -> Element {
    rsx! {
        div { class: "detail-row",
            span { class: "detail-label", "{label}" }
            span { class: "detail-value", "{value}" }
        }
    }
}

// ============================================================================
// Helpers
// ============================================================================

fn color_class(pct: f32) -> &'static str {
    if pct > 90.0 {
        "critical"
    } else if pct > 70.0 {
        "warning"
    } else {
        "normal"
    }
}

fn format_uptime(s: u64) -> String {
    let d = s / 86400;
    let h = (s % 86400) / 3600;
    let m = (s % 3600) / 60;
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1_073_741_824.0
}

fn format_speed(bytes_per_sec: u64) -> String {
    let f = bytes_per_sec as f64;
    if f >= 1_048_576.0 {
        format!("{:.1} MB/s", f / 1_048_576.0)
    } else if f >= 1_024.0 {
        format!("{:.1} KB/s", f / 1_024.0)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}

fn format_bytes(bytes: u64) -> String {
    let f = bytes as f64;
    if f >= 1_073_741_824.0 {
        format!("{:.2} GB", f / 1_073_741_824.0)
    } else if f >= 1_048_576.0 {
        format!("{:.1} MB", f / 1_048_576.0)
    } else if f >= 1_024.0 {
        format!("{:.1} KB", f / 1_024.0)
    } else {
        format!("{bytes} B")
    }
}
