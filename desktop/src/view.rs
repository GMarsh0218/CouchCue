//! Couch Cue Rune UI: Connect phone screen, Downloads manager, Settings
//! (Connections/Folders/Downloads/Credits), anchored dropdown selects, secret inputs,
//! and responsive layout.

use rune::{
    col, el, icon, row, secret_input, text, text_input, Align, ChromeInsets, Color, Cursor, Cx, El,
    Icon, ImageFilter, ScrollSpec, Side, SurfaceFit, TextEdit, Tx,
};

use crate::api::{self, SecretAction, TorrentItem};
use crate::state::{
    AppState, ConfirmDownloadAction, DropdownId, FolderField, SettingsTab, ViewTab,
};
use crate::theme::{self as t, palette, Colors};

pub const TITLEBAR_HEIGHT: f32 = 52.0;
pub const TITLEBAR_HEIGHT_COMPACT: f32 = 44.0;

static SETTINGS_GEAR_ICON: Icon = Icon {
    name: "settings-gear",
    view: 24.0,
    body: r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" stroke-width="1.8"/>"#,
};

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let (win_w, win_h) = cx.window_size();
    let compact = win_h <= 680.0;
    let narrow = win_w <= 550.0;
    let pad_x = if win_w <= 460.0 {
        16.0
    } else if narrow {
        20.0
    } else {
        24.0
    };
    let dark = cx.system_dark();
    let pal = palette(dark);

    let titlebar_h = if compact {
        TITLEBAR_HEIGHT_COMPACT
    } else {
        TITLEBAR_HEIGHT
    };
    cx.titlebar_height(titlebar_h);
    cx.caption_color(pal.green);
    let insets = cx.chrome_insets();

    let root_bg = if cx.window_backdrop().is_active() && s.window_focused {
        Color::TRANSPARENT
    } else {
        pal.bg
    };

    let mut overlays: Vec<El> = Vec::new();

    let header = header_bar(s, pad_x, compact, narrow, titlebar_h, insets, pal);
    let nav = nav_bar(s, pad_x, compact, narrow, pal);
    let main = match s.view {
        ViewTab::Connect => connect_panel(s, pad_x, win_h, compact, dark, pal),
        ViewTab::Downloads => downloads_panel(s, pad_x, narrow, pal, &mut overlays),
        ViewTab::Settings => settings_panel(s, pad_x, narrow, pal, &mut overlays),
    };

    let mut root = col()
        .key("tray-app")
        .w_full()
        .h_full()
        .fill(root_bg)
        .child(header)
        .child(nav)
        .child(main);

    for overlay in overlays {
        root = root.child(overlay);
    }
    root
}

fn header_bar(
    s: &AppState,
    pad_x: f32,
    compact: bool,
    narrow: bool,
    titlebar_h: f32,
    insets: ChromeInsets,
    pal: &'static Colors,
) -> El {
    let logo_size = if narrow {
        22.0
    } else if compact {
        26.0
    } else {
        30.0
    };
    let logo_radius = if narrow {
        5.0
    } else if compact {
        6.0
    } else {
        7.0
    };

    let logo_el = if let Some(px) = crate::qr::brand_logo_pixels() {
        el().key("brand-logo")
            .size(logo_size, logo_size)
            .radius(logo_radius)
            .pixels(px)
            .a11y_hidden()
    } else {
        el().key("brand-logo-fallback")
            .size(logo_size, logo_size)
            .radius(logo_radius)
            .fill(pal.primary_fill)
            .center()
            .a11y_hidden()
            .child(text("▶").font(t::BUTTON_PRIMARY).color(pal.on_primary))
    };

    let (brand_bold, brand_regular) = if narrow {
        (t::BRAND_BOLD_COMPACT, t::BRAND_REGULAR_COMPACT)
    } else {
        (t::BRAND_BOLD, t::BRAND_REGULAR)
    };

    let brand = row()
        .key("tray-brand")
        .items_center()
        .gap(if narrow { 7.0 } else { 9.0 })
        .child(logo_el)
        .child(
            row()
                .items_start()
                .child(text("Couch ").font(brand_bold).color(pal.green))
                .child(text("Cue").font(brand_regular).color(pal.green))
                .child(
                    text("®")
                        .font(t::BRAND_SUP)
                        .color(pal.green)
                        .pl(2.0)
                        .pt(2.0),
                ),
        );

    let dot_color = if s.ready && !s.shutting_down && s.error.is_empty() {
        pal.dot_online
    } else {
        pal.dot_starting
    };
    let mut dot = el()
        .key("status-dot")
        .size(7.0, 7.0)
        .radius(3.5)
        .fill(dot_color)
        .a11y_hidden();
    if s.ready && !s.shutting_down && s.error.is_empty() {
        dot = dot.shadow(0.0, 4.0, pal.dot_online.alpha(0.45));
    }

    let status = row()
        .key("tray-status")
        .role("status")
        .items_center()
        .gap(if narrow { 6.0 } else { 8.0 })
        .child(dot)
        .child(text(s.status_label()).font(t::STATUS).color(pal.muted));

    let pr = if insets.trailing > 0.0 {
        insets.trailing + if narrow { 8.0 } else { 14.0 }
    } else {
        pad_x
    };

    row()
        .key("header")
        .w_full()
        .h(titlebar_h)
        .pl(insets.leading + pad_x)
        .pr(pr)
        .items_center()
        .justify_between()
        .gap(if narrow { 8.0 } else { 16.0 })
        .window_drag()
        .border_sides([0.0, 0.0, 1.0, 0.0], pal.border)
        .child(brand)
        .child(status)
}

fn nav_bar(s: &AppState, pad_x: f32, compact: bool, narrow: bool, pal: &'static Colors) -> El {
    let tab = |id: ViewTab, key: &'static str, label: &'static str, badge: Option<usize>| {
        let active = s.view == id;
        let mut inner = row().items_center().gap(6.0).child(
            text(label)
                .font(if active {
                    t::NAV_TAB_ACTIVE
                } else {
                    t::NAV_TAB
                })
                .color(if active { pal.green } else { pal.muted })
                .a11y_hidden(),
        );
        if let Some(count) = badge.filter(|&n| n > 0) {
            inner = inner.child(
                el().key("nav-downloads-badge")
                    .px(6.0)
                    .py(1.0)
                    .radius(9.0)
                    .fill(if active {
                        pal.primary_fill
                    } else {
                        pal.badge_bg
                    })
                    .a11y_hidden()
                    .child(text(count.to_string()).font(t::BADGE).color(if active {
                        pal.on_primary
                    } else {
                        pal.badge_text
                    })),
            );
        }

        el().key(key)
            .role("tab")
            .label(label)
            .a11y_selected(active)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .py(if compact { 9.0 } else { 13.0 })
            .border_sides(
                [0.0, 0.0, 2.0, 0.0],
                if active {
                    pal.green
                } else {
                    Color::TRANSPARENT
                },
            )
            .focus_ring(2.0, 2.0, pal.focus_ring)
            .on_press(move |s: &mut AppState| s.switch_view(id))
            .child(inner)
    };

    let downloads_count = s.downloads.items.len();

    let tabs = row()
        .role("tablist")
        .label("Desktop navigation")
        .gap(if narrow { 18.0 } else { 28.0 })
        .child(tab(ViewTab::Connect, "nav-connect", "Connect phone", None))
        .child(tab(
            ViewTab::Downloads,
            "nav-downloads",
            "Downloads",
            Some(downloads_count),
        ));

    row()
        .key("nav")
        .w_full()
        .px(pad_x)
        .items_center()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], pal.border)
        .child(tabs)
        .child(settings_gear_button(s, pal))
}

fn connect_panel(
    s: &AppState,
    pad_x: f32,
    win_h: f32,
    compact: bool,
    dark: bool,
    pal: &'static Colors,
) -> El {
    let py = if compact { 8.0 } else { 20.0 };
    let err_trim = if s.error.is_empty() { 0.0 } else { 52.0 };
    let qr_size = if compact {
        (win_h - 405.0 - err_trim).clamp(96.0, 184.0)
    } else {
        (win_h - 425.0 - err_trim).clamp(116.0, 210.0)
    };

    let mut content = col()
        .key("connect-panel")
        .w_full()
        .max_w(440.0)
        .items_center()
        .gap(if compact { 5.0 } else { 10.0 });

    if !s.error.is_empty() {
        content = content.child(error_banner("tray-error", &s.error, pal));
    }

    let h1_font = if compact {
        t::CONNECT_H1_COMPACT
    } else {
        t::CONNECT_H1
    };

    content = content.child(
        col()
            .key("connect-heading")
            .items_center()
            .child(
                text("Scan to open Couch Cue")
                    .font(h1_font)
                    .color(pal.green),
            )
            .padding(10.0),
    );

    let qr_inner = if let Some(px) = &s.qr_pixels {
        el().key("qr-image")
            .role("img")
            .label("Scan to open Couch Cue on your phone")
            .w_full()
            .h_full()
            .pixels(px)
            .image_filter(ImageFilter::Nearest)
    } else {
        let placeholder = if !s.phone_error.is_empty() {
            "Phone connection unavailable"
        } else if !s.error.is_empty() {
            "Connection unavailable"
        } else {
            "Preparing your connection…"
        };
        el().key("qr-placeholder")
            .role("status")
            .w_full()
            .h_full()
            .center()
            .padding(18.0)
            .child(
                text(placeholder)
                    .font(t::BODY)
                    .color(pal.muted)
                    .align(Align::Center)
                    .wrap(),
            )
    };
    let qr_card = el()
        .key("qr-card")
        .size(qr_size, qr_size)
        .padding(if compact { 5.0 } else { 8.0 })
        .radius(12.0)
        .fill(if s.qr_pixels.is_some() {
            pal.qr_card
        } else {
            pal.surface
        })
        .border(1.0, pal.border)
        .shadow(
            6.0,
            20.0,
            if dark {
                Color::BLACK.alpha(0.28)
            } else {
                pal.green.alpha(0.05)
            },
        )
        .child(qr_inner);
    content = content.child(qr_card);

    if !s.phone_link.is_empty() {
        content = content.child(
            el().key("phone-link")
                .role("button")
                .label(s.phone_link.clone())
                .focusable(true)
                .cursor(Cursor::Pointer)
                .px(8.0)
                .py(4.0)
                .radius(6.0)
                .hover(pal.surface)
                .focus_ring(2.0, 2.0, pal.focus_ring)
                .on_press(|s: &mut AppState, tx: &mut Tx| s.copy_phone_link(tx))
                .child(
                    text(s.phone_link.clone())
                        .font(t::LINK)
                        .color(pal.muted)
                        .align(Align::Center)
                        .wrap_anywhere()
                        .a11y_hidden(),
                ),
        );
    }

    if !s.phone_error.is_empty() {
        content = content.child(
            text(s.phone_error.clone())
                .key("phone-error")
                .role("alert")
                .font(t::BODY)
                .color(pal.error_text)
                .align(Align::Center)
                .wrap(),
        );
    }

    let code_display = if s.code.is_empty() {
        "Starting…"
    } else {
        s.code.as_str()
    };

    let pairing_card = col()
        .key("pairing-card")
        .min_w(180.0)
        .px(20.0)
        .py(if compact { 5.0 } else { 8.0 })
        .items_center()
        .gap(if compact { 1.0 } else { 2.0 })
        .radius(8.0)
        .fill(pal.surface)
        .border(1.0, pal.border_card)
        .hover(if s.code.is_empty() {
            pal.surface
        } else {
            pal.surface_hover
        })
        .cursor(if s.code.is_empty() {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .on_press(|s: &mut AppState, tx: &mut Tx| s.copy_code(tx))
        .child(
            text("YOUR CONNECT CODE")
                .key("connect-code-label")
                .font(t::EYEBROW)
                .color(pal.green)
                .align(Align::Center),
        )
        .child(
            text(code_display.to_string())
                .key("connect-code")
                .font(if compact { t::CODE_COMPACT } else { t::CODE })
                .color(pal.green)
                .align(Align::Center)
                .selectable(true),
        );
    content = content.child(pairing_card);

    let wifi_note = col()
        .key("wifi-note")
        .items_center()
        .py(if compact { 2.0 } else { 4.0 })
        .child(
            text("Keep your phone and PC on the same Wi-Fi.")
                .font(t::BODY)
                .color(pal.muted)
                .align(Align::Center),
        )
        .child(
            row()
                .items_center()
                .justify_center()
                .flex_wrap()
                .child(text("Enter this code in ").font(t::BODY).color(pal.muted))
                .child(
                    text("Connect computer")
                        .font(t::BODY_STRONG)
                        .color(pal.green),
                )
                .child(text(" on your phone.").font(t::BODY).color(pal.muted)),
        );
    content = content.child(wifi_note);

    let open_btn = primary_button(
        "open-pc-app",
        "Open Couch Cue on this PC   ↗",
        !s.ready || s.shutting_down,
        pal,
        |s: &mut AppState, tx: &mut Tx| s.open_pc_app(tx),
    );
    content = content.child(open_btn);

    if !s.toast.is_empty() {
        content = content.child(
            text(s.toast.clone())
                .key("tray-message")
                .role("status")
                .font(t::SMALL)
                .color(pal.green)
                .align(Align::Center),
        );
    }

    col()
        .key("main-connect")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(pad_x)
        .py(py)
        .items_center()
        .justify_center()
        .child(content)
}

fn downloads_panel(
    s: &AppState,
    pad_x: f32,
    narrow: bool,
    pal: &'static Colors,
    overlays: &mut Vec<El>,
) -> El {
    let d = &s.downloads;
    let mut inner = col().key("downloads-page").w_full().gap(14.0);

    if !s.error.is_empty() {
        inner = inner.child(error_banner("tray-error", &s.error, pal));
    }

    if !s.ready {
        let msg = if !s.error.is_empty() {
            "Downloads are unavailable until Couch Cue starts."
        } else {
            "Waiting for Couch Cue to start…"
        };
        inner = inner.child(
            text(msg)
                .key("downloads-waiting")
                .role("status")
                .font(t::BODY)
                .color(pal.muted),
        );
    } else {
        let dl_folder = s
            .saved_options
            .as_ref()
            .map(|o| o.download_folder.trim().to_string())
            .unwrap_or_default();
        let mut header_actions = row().items_center().gap(8.0);
        if !dl_folder.is_empty() {
            let folder_clone = dl_folder.clone();
            header_actions = header_actions.child(compact_button(
                "downloads-open-folder",
                if narrow { "📂" } else { "Open folder" },
                "Open download folder",
                false,
                false,
                pal,
                move |s, tx| s.open_local_folder(&folder_clone, tx),
            ));
        }
        header_actions = header_actions.child(compact_button(
            "downloads-refresh",
            if narrow {
                "↻"
            } else if d.loading {
                "Updating…"
            } else {
                "Refresh"
            },
            "Refresh downloads",
            d.loading,
            false,
            pal,
            |s, _| s.refresh_downloads(false),
        ));

        if !d.engine_ready {
            let err_text = if d.engine_error.is_empty() {
                "Downloads are unavailable. Restart Couch Cue and try again."
            } else {
                d.engine_error.as_str()
            };
            inner = inner.child(
                col()
                    .key("downloads-unavailable")
                    .w_full()
                    .padding(22.0)
                    .gap(10.0)
                    .items_center()
                    .radius(10.0)
                    .fill(pal.surface)
                    .border(1.0, pal.border_card)
                    .child(
                        text("Downloads are unavailable.")
                            .font(t::SETTINGS_H3)
                            .color(pal.green),
                    )
                    .child(
                        text(err_text)
                            .role("alert")
                            .font(t::BODY)
                            .color(pal.error_text)
                            .align(Align::Center)
                            .wrap(),
                    )
                    .child(secondary_button(
                        "downloads-retry-engine",
                        "Try again",
                        d.loading,
                        pal,
                        |s, _| s.refresh_downloads(false),
                    )),
            );
        } else {
            let (total, transferring, total_down, total_up) = d.summary();
            inner = inner.child(downloads_summary_bar(
                total,
                transferring,
                total_down,
                total_up,
                narrow,
                pal,
            ));

            let filter_options: &[(&str, &str)] = &[
                ("all", "All torrents"),
                ("active", "Actively transferring"),
                ("Downloading", "Downloading"),
                ("Seeding", "Seeding"),
                ("Paused", "Paused"),
                ("Queued", "Queued"),
                ("Error", "Error"),
            ];
            let filter_control = row()
                .items_center()
                .gap(8.0)
                .child(text("Show").font(t::LABEL).color(pal.green))
                .child(
                    el().w(if narrow { 150.0 } else { 188.0 })
                        .child(select_dropdown(
                            s,
                            DropdownId::DownloadFilter,
                            "downloads-filter",
                            "Filter downloads",
                            &d.filter,
                            filter_options,
                            false,
                            pal,
                            |s, val| s.set_downloads_filter(val),
                            overlays,
                        )),
                );

            inner = inner.child(
                row()
                    .key("downloads-toolbar")
                    .w_full()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(8.0)
                    .child(filter_control)
                    .child(header_actions),
            );

            if !d.error.is_empty() {
                inner = inner.child(
                    row()
                        .key("downloads-error")
                        .role("alert")
                        .w_full()
                        .padding(12.0)
                        .gap(10.0)
                        .items_center()
                        .justify_between()
                        .radius(8.0)
                        .fill(pal.error_bg)
                        .border(1.0, pal.error_border)
                        .child(
                            text(d.error.clone())
                                .font(t::BODY)
                                .color(pal.error_text)
                                .wrap()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(text_link_button(
                            "downloads-error-retry",
                            "Try again",
                            pal,
                            |s, _| s.refresh_downloads(false),
                        )),
                );
            }

            if !d.action_error.is_empty() {
                inner = inner.child(error_banner("downloads-action-error", &d.action_error, pal));
            }

            if !d.message.is_empty() {
                inner = inner.child(
                    text(d.message.clone())
                        .key("downloads-message")
                        .role("status")
                        .font(t::BODY)
                        .color(pal.green)
                        .wrap(),
                );
            }

            let visible = d.filtered_items();
            let move_in_visible = d
                .moving
                .as_ref()
                .is_some_and(|mv| visible.iter().any(|t| t.torrent_id == mv.torrent_id));
            if d.moving.is_some() && !move_in_visible {
                inner = inner.child(move_download_card(s, true, pal, overlays));
            }

            if !visible.is_empty() {
                let mut list = col().key("downloads-list").w_full().gap(12.0);
                for item in visible {
                    list = list.child(torrent_card(s, item, narrow, pal, overlays));
                }
                inner = inner.child(list);
            } else if d.loaded && d.error.is_empty() {
                let is_filtered = !d.items.is_empty();
                let mut empty = col()
                    .key("downloads-empty")
                    .w_full()
                    .padding(26.0)
                    .gap(10.0)
                    .items_center()
                    .radius(10.0)
                    .fill(pal.surface)
                    .border(1.0, pal.border_card)
                    .child(
                        text(if is_filtered {
                            "No torrents match this filter."
                        } else {
                            "Your download queue is empty."
                        })
                        .font(t::SETTINGS_H3)
                        .color(pal.green),
                    )
                    .child(
                        text(if is_filtered {
                            "Choose another filter to see more torrents."
                        } else {
                            "Start a download from Couch Cue on your phone or browser to see it here."
                        })
                        .font(t::BODY)
                        .color(pal.muted)
                        .align(Align::Center)
                        .wrap(),
                    );
                if is_filtered {
                    empty = empty.child(secondary_button(
                        "downloads-clear-filter",
                        "Show all torrents",
                        false,
                        pal,
                        |s, _| s.set_downloads_filter("all"),
                    ));
                } else {
                    empty = empty.child(primary_button(
                        "downloads-open-pc-app",
                        "Open Couch Cue on this PC   ↗",
                        !s.ready || s.shutting_down,
                        pal,
                        |s, tx| s.open_pc_app(tx),
                    ));
                }
                inner = inner.child(empty);
            }
        }
    }

    if !s.toast.is_empty() {
        inner = inner.child(
            text(s.toast.clone())
                .key("tray-message")
                .role("status")
                .font(t::SMALL)
                .color(pal.green),
        );
    }

    col()
        .key("main-downloads")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(pad_x)
        .pt(20.0)
        .pb(68.0)
        .child(inner)
}

fn downloads_summary_bar(
    total: usize,
    transferring: usize,
    total_down: u64,
    total_up: u64,
    narrow: bool,
    pal: &'static Colors,
) -> El {
    let cell = |key: &'static str, label: &'static str, value: String| {
        col()
            .key(key)
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .child(text(label).font(t::SMALL).color(pal.muted))
            .child(text(value).font(t::STAT_VALUE).color(pal.green))
    };

    let c1 = cell("stat-total", "Downloads", total.to_string());
    let c2 = cell("stat-active", "Transferring", transferring.to_string());
    let c3 = cell(
        "stat-down",
        "Download",
        format!("↓ {}/s", api::format_bytes(total_down)),
    );
    let c4 = cell(
        "stat-up",
        "Upload",
        format!("↑ {}/s", api::format_bytes(total_up)),
    );

    if narrow {
        col()
            .key("downloads-summary")
            .w_full()
            .padding(14.0)
            .gap(12.0)
            .radius(9.0)
            .fill(pal.surface)
            .border(1.0, pal.border_card)
            .child(row().w_full().gap(12.0).child(c1).child(c2))
            .child(row().w_full().gap(12.0).child(c3).child(c4))
    } else {
        row()
            .key("downloads-summary")
            .w_full()
            .padding(16.0)
            .gap(14.0)
            .radius(9.0)
            .fill(pal.surface)
            .border(1.0, pal.border_card)
            .child(c1)
            .child(c2)
            .child(c3)
            .child(c4)
    }
}

fn move_download_card(
    s: &AppState,
    show_title: bool,
    pal: &'static Colors,
    overlays: &mut Vec<El>,
) -> El {
    let Some(mv) = &s.downloads.moving else {
        return el();
    };
    let locked = s.downloads.any_action_busy();
    let has_movies = !mv.movies_folder.trim().is_empty();
    let has_tv = !mv.tv_folder.trim().is_empty();

    let move_options: &[(&str, &str)] = &[
        ("moviesFolder", "Movies folder"),
        ("tvFolder", "TV Show folder"),
        ("custom", "Another folder…"),
    ];

    let mut card = col()
        .key("move-download-panel")
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(8.0)
        .fill(pal.surface)
        .border(1.5, pal.green)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text("Move download").font(t::SETTINGS_H3).color(pal.green))
                .child(text_link_button("move-close", "Cancel", pal, |s, _| {
                    s.close_move_dialog();
                })),
        );
    if show_title {
        card = card.child(
            text(mv.torrent_name.clone())
                .key("move-torrent-name")
                .font(t::BODY_STRONG)
                .color(pal.green)
                .wrap_anywhere(),
        );
    }
    card = card.child(
        text(if mv.is_finished {
            "The downloaded files will move to this folder."
        } else {
            "The files will move to this folder when the download finishes."
        })
        .font(t::SMALL)
        .color(pal.muted)
        .wrap(),
    );

    if mv.loading_options {
        return card.child(
            text("Loading saved folders…")
                .key("move-loading")
                .role("status")
                .font(t::SMALL)
                .color(pal.muted),
        );
    }

    card = card.child(field_group(
        "move-field-destination",
        "Destination on this PC",
        select_dropdown(
            s,
            DropdownId::MoveDestination,
            "move-destination",
            "Destination on this PC",
            &mv.folder_key,
            move_options,
            locked,
            pal,
            |s, val| {
                if let Some(m) = s.downloads.moving.as_mut() {
                    m.folder_key = val.to_string();
                    m.error.clear();
                }
            },
            overlays,
        ),
        None,
        pal,
    ));

    if mv.folder_key == "custom" {
        card = card.child(
            row()
                .key("move-custom-row")
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    styled_text_input(
                        "move-custom-path",
                        "Destination folder path",
                        &mv.custom_path,
                        "Choose or enter a folder on this PC",
                        locked,
                        pal,
                        |s: &mut AppState| {
                            &mut s
                                .downloads
                                .moving
                                .as_mut()
                                .expect("move dialog open")
                                .custom_path
                        },
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(secondary_button(
                    "move-browse-pc",
                    "Browse PC",
                    locked,
                    pal,
                    |s, tx| s.browse_move_folder(tx),
                )),
        );
    } else {
        let preview = match mv.folder_key.as_str() {
            "moviesFolder" if has_movies => mv.movies_folder.trim().to_string(),
            "moviesFolder" => "Movies folder is not set in Settings yet.".to_string(),
            "tvFolder" if has_tv => mv.tv_folder.trim().to_string(),
            "tvFolder" => "TV Show folder is not set in Settings yet.".to_string(),
            _ => String::new(),
        };
        card = card.child(
            text(preview)
                .key("move-folder-preview")
                .font(t::SMALL)
                .color(pal.muted)
                .wrap_anywhere(),
        );
    }

    if !mv.error.is_empty() {
        card = card.child(
            text(mv.error.clone())
                .key("move-error")
                .role("alert")
                .font(t::SMALL)
                .color(pal.error_text)
                .wrap(),
        );
    }

    let can_submit = s.downloads.move_enabled
        && match mv.folder_key.as_str() {
            "moviesFolder" => has_movies,
            "tvFolder" => has_tv,
            _ => !mv.custom_path.text.trim().is_empty(),
        };
    let submit_label = if mv.busy {
        "Requesting…"
    } else if mv.is_finished {
        "Move download"
    } else {
        "Move when finished"
    };

    card.child(
        row()
            .key("move-actions")
            .gap(8.0)
            .items_center()
            .child(primary_button(
                "move-submit",
                submit_label,
                locked || !can_submit,
                pal,
                |s, _| s.submit_move_download(),
            ))
            .child(secondary_button(
                "move-cancel",
                "Cancel",
                mv.busy,
                pal,
                |s, _| s.close_move_dialog(),
            )),
    )
}

fn media_sleeve_icon(kind: api::MediaKind, fg: Color) -> El {
    match kind {
        api::MediaKind::Movie => row()
            .size(20.0, 15.0)
            .radius(2.5)
            .border(1.4, fg.alpha(0.9))
            .items_stretch()
            .justify_between()
            .px(3.5)
            .child(el().w(1.2).h_full().fill(fg.alpha(0.75)))
            .child(el().w(1.2).h_full().fill(fg.alpha(0.75))),
        api::MediaKind::Tv => col()
            .items_center()
            .gap(2.0)
            .child(el().size(20.0, 13.0).radius(2.5).border(1.4, fg.alpha(0.9)))
            .child(el().size(10.0, 1.5).radius(1.0).fill(fg.alpha(0.8))),
        api::MediaKind::Media => text("↓").font(t::SLEEVE_ICON).color(fg.alpha(0.9)),
    }
}

static PAUSE_ICON: Icon = Icon {
    name: "download-pause",
    view: 24.0,
    body: r#"<path d="M8 5v14M16 5v14" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static RESUME_ICON: Icon = Icon {
    name: "download-resume",
    view: 24.0,
    body: r#"<path d="M6 4v16l13-8z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static REFRESH_ICON: Icon = Icon {
    name: "download-refresh",
    view: 24.0,
    body: r#"<path d="M21 10a9 9 0 1 0-2 8M21 4v6h-6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static FOLDER_ICON: Icon = Icon {
    name: "download-folder",
    view: 24.0,
    body: r#"<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static INFO_ICON: Icon = Icon {
    name: "download-info",
    view: 24.0,
    body: r#"<path d="M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M12 11v5m0-9v.2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static MOVE_ICON: Icon = Icon {
    name: "download-move",
    view: 24.0,
    body: r#"<path d="M3 19V5h6l3 3h9v11H3ZM9 14h7m-3-3 3 3-3 3" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static TRASH_ICON: Icon = Icon {
    name: "download-trash",
    view: 24.0,
    body: r#"<path d="M3 6h18M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static REMOVE_ICON: Icon = Icon {
    name: "download-remove",
    view: 24.0,
    body: r#"<path d="M4 6h16M4 12h10M4 18h8m4-4 6 6m0-6-6 6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static MORE_ICON: Icon = Icon {
    name: "download-more",
    view: 24.0,
    body: r#"<path d="M4 12h1m6 0h1m6 0h1" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

enum DownloadButton {
    Standard,
    Primary,
    Danger,
}

fn download_button(
    key: String,
    (symbol, style): (&'static Icon, DownloadButton),
    label: &'static str,
    description: String,
    disabled: bool,
    pal: &'static Colors,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let (fg, bg, hover) = match style {
        DownloadButton::Standard => (pal.green, Color::TRANSPARENT, pal.secondary_hover),
        DownloadButton::Primary => (pal.on_primary, pal.primary_fill, pal.primary_hover),
        DownloadButton::Danger => (pal.error_text, Color::TRANSPARENT, pal.error_bg),
    };
    let mut button = row()
        .key(key)
        .fill(bg)
        .role("button")
        .label(description)
        .h(36.0)
        .gap(8.0)
        .items_center()
        .radius(9.0)
        .disabled(disabled)
        .opacity(if disabled { 0.5 } else { 1.0 })
        .focusable(!disabled)
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .child(icon(symbol, 17.0).color(fg).a11y_hidden());
    if !matches!(style, DownloadButton::Primary) {
        button = button.border(1.0, pal.border_card);
    }
    button = if label.is_empty() {
        button.w(36.0).justify_center()
    } else {
        button
            .px(10.0)
            .child(text(label).font(t::BUTTON_COMPACT).color(fg).a11y_hidden())
    };
    if !disabled {
        button = button
            .cursor(Cursor::Pointer)
            .hover(hover)
            .on_press(on_press);
    }
    button
}

fn torrent_card(
    s: &AppState,
    t: &TorrentItem,
    narrow: bool,
    pal: &'static Colors,
    overlays: &mut Vec<El>,
) -> El {
    let tid = t.torrent_id.clone();
    let d = &s.downloads;
    let progress = t.progress.clamp(0.0, 100.0);
    let frac = (progress / 100.0) as f32;

    let parsed = api::parse_release_name(&t.name, &t.kind);
    let dest = api::transfer_destination(t);
    let a11y_name = parsed.title.clone();
    let state_label = if t.state.is_empty() {
        "Unknown"
    } else {
        t.state.as_str()
    };

    let is_error = state_label == "Error" || state_label == "Deleting";
    let is_paused = state_label == "Paused" || state_label == "Queued";
    let is_downloading = state_label == "Downloading";
    let is_seeding = state_label == "Seeding";

    let (badge_bg, badge_fg, dot_color) = if is_error {
        (pal.error_bg, pal.error_text, pal.error_text)
    } else if is_paused {
        (pal.badge_muted_bg, pal.badge_muted_text, pal.muted)
    } else {
        (pal.badge_bg, pal.badge_text, pal.progress_fill)
    };

    let sleeve_bg = if is_error {
        pal.sleeve_error
    } else if parsed.media_kind == api::MediaKind::Tv {
        pal.sleeve_tv
    } else {
        pal.sleeve_movie
    };
    let poster_w = if narrow { 64.0 } else { 86.0 };
    let poster_h = poster_w * 1.5;
    let menu_open = d.open_menu_id.as_deref() == Some(tid.as_str());
    let details = menu_open && d.show_details;
    let advanced = d.show_advanced || details;

    let poster_frame = if let Some(px) = s.downloads.poster_pixels(&t.poster) {
        el().key(format!("torrent-poster-{}", t.torrent_id))
            .size(poster_w, poster_h)
            .fill(pal.poster_bg)
            .pixels_fit(px, SurfaceFit::Fill)
            .image_filter(ImageFilter::Linear)
            .a11y_hidden()
    } else {
        el().key(format!("torrent-poster-fallback-{}", t.torrent_id))
            .size(poster_w, poster_h)
            .fill(sleeve_bg)
            .center()
            .a11y_hidden()
            .child(media_sleeve_icon(parsed.media_kind, pal.sleeve_fg))
    };

    let sleeve = col()
        .key(format!("torrent-sleeve-{}", t.torrent_id))
        .w(poster_w)
        .radius(7.0)
        .clip_rounded(7.0)
        .border(1.0, pal.border_card)
        .child(poster_frame);

    let mut title_meta = row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(6.0)
        .child(
            text(parsed.title.clone())
                .key(format!("torrent-title-{tid}"))
                .font(t::CARD_TITLE)
                .color(pal.green)
                .wrap_anywhere(),
        );
    if let Some(quality) = parsed.quality {
        title_meta = title_meta.child(
            row()
                .key(format!("torrent-quality-{tid}"))
                .px(6.0)
                .py(3.0)
                .radius(5.0)
                .fill(pal.surface)
                .child(text(quality).font(t::BADGE).color(pal.green)),
        );
    }

    let state_pill = row()
        .items_center()
        .gap(5.0)
        .px(8.0)
        .py(3.5)
        .radius(5.0)
        .fill(badge_bg)
        .child(
            el().size(6.0, 6.0)
                .radius(3.0)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(text(state_label).font(t::BADGE).color(badge_fg));

    let mut title_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(title_meta);

    let bar_color = if is_error {
        pal.error_text
    } else if is_paused {
        pal.muted
    } else {
        pal.progress_fill
    };
    let mut progress_track = el().w_full().h(7.0).radius(3.5).fill(pal.progress_track);
    if frac > 0.0 {
        progress_track =
            progress_track.child(el().h_full().w_frac(frac).radius(3.5).fill(bar_color));
    }

    let size_text = format!(
        "{} / {}",
        api::format_bytes(t.total_done),
        api::format_bytes(t.total_wanted)
    );
    let progress_el = row()
        .key("progress")
        .w_full()
        .items_center()
        .gap(10.0)
        .child(progress_track.grow(1.0).min_w(0.0))
        .child(
            text(format!("{}%", (progress * 10.0).round() / 10.0))
                .font(t::LABEL)
                .color(pal.green),
        );

    let mut stats = row()
        .key("metrics")
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(8.0)
        .child(state_pill);
    if is_downloading || advanced {
        stats = stats.child(
            text(format!(
                "↓ {}/s",
                api::format_bytes(t.download_payload_rate)
            ))
            .font(t::SMALL)
            .color(pal.muted),
        );
    }
    if is_seeding || advanced {
        stats = stats.child(
            text(format!("↑ {}/s", api::format_bytes(t.upload_payload_rate)))
                .font(t::SMALL)
                .color(pal.muted),
        );
    }
    if is_downloading {
        let eta = api::format_eta(t.eta);
        let eta_label = if t.eta.is_some_and(|s| s > 0) {
            format!("{eta} left")
        } else {
            eta
        };
        stats = stats.child(text(eta_label).font(t::LABEL).color(pal.green));
    }
    if advanced {
        stats = stats.child(
            text(format!("{} seeds / {} peers", t.num_seeds, t.num_peers))
                .font(t::SMALL)
                .color(pal.muted),
        );
    }
    let mut totals = row()
        .items_center()
        .flex_wrap()
        .gap(8.0)
        .child(text(size_text).font(t::LABEL).color(pal.green));
    if t.ratio.is_finite() {
        totals = totals
            .child(el().size(1.0, 13.0).fill(pal.border_card))
            .child(
                text(format!("Ratio {:.2}", t.ratio))
                    .font(t::SMALL)
                    .color(pal.muted),
            );
    }

    let any_busy = d.any_action_busy();
    let this_busy = d.busy_torrent_id.as_deref() == Some(t.torrent_id.as_str());
    let has_recovery = t.recovery_paths.len() == 2;
    let mut actions = row().key("actions").items_center().gap(6.0).flex_wrap();
    if let Some(action) = &t.action {
        let label = if this_busy && matches!(d.busy_action, Some("pause" | "resume")) {
            "Updating…"
        } else if action == "retry" {
            "Retry"
        } else if action == "resume" || t.state == "Paused" {
            "Resume"
        } else {
            "Pause"
        };
        let tid_c = tid.clone();
        let symbol = match label {
            "Resume" => &RESUME_ICON,
            "Pause" => &PAUSE_ICON,
            _ => &REFRESH_ICON,
        };
        title_row = title_row.child(
            download_button(
                format!("torrent-toggle-{tid}"),
                (symbol, DownloadButton::Standard),
                "",
                format!("{label} {a11y_name}"),
                t.moving || t.deletion_pending || has_recovery || any_busy,
                pal,
                move |s, _| s.pause_or_resume_download(tid_c.clone()),
            )
            .radius(18.0)
            .fill(pal.surface),
        );
    }
    if !t.download_location.is_empty() {
        let loc = t.download_location.clone();
        actions = actions.child(download_button(
            format!("torrent-open-{tid}"),
            (
                &FOLDER_ICON,
                if t.is_finished {
                    DownloadButton::Primary
                } else {
                    DownloadButton::Standard
                },
            ),
            "Open",
            format!("Open folder for {a11y_name}"),
            t.deletion_pending || t.moving,
            pal,
            move |s, tx| s.open_local_folder(&loc, tx),
        ));
    }
    let menu_id = tid.clone();
    actions = actions.child(
        download_button(
            format!("torrent-more-{tid}"),
            (&MORE_ICON, DownloadButton::Standard),
            "",
            format!("More actions for {a11y_name}"),
            false,
            pal,
            move |s, _| s.toggle_torrent_menu(menu_id.clone()),
        )
        .fill(if menu_open {
            pal.surface
        } else {
            Color::TRANSPARENT
        }),
    );

    let bottom_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(8.0)
        .child(totals)
        .child(actions);

    let mut content = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .child(title_row.key("title"))
        .child(stats)
        .child(progress_el);

    if !t.error.is_empty() {
        content = content.child(
            text(t.error.clone())
                .key("error")
                .role("alert")
                .font(t::SMALL)
                .color(pal.error_text)
                .wrap(),
        );
    }

    if let Some(reason_text) = api::format_pause_reason(&t.pause_reason) {
        content = content.child(
            text(reason_text)
                .key("pause-reason")
                .font(t::SMALL)
                .color(pal.muted)
                .wrap(),
        );
    }

    content = content.child(bottom_row);
    if (advanced || t.moving) && !dest.primary.is_empty() {
        content = content.child(
            text(dest.primary.clone())
                .key(format!("torrent-destination-{tid}"))
                .font(t::SMALL)
                .color(pal.muted)
                .wrap_anywhere(),
        );
    }
    if advanced && parsed.has_raw_release {
        content = content.child(
            text(parsed.raw.clone())
                .key(format!("torrent-raw-{tid}"))
                .font(t::SMALL)
                .color(pal.muted)
                .wrap_anywhere(),
        );
    }
    if advanced && !dest.staging.is_empty() {
        content = content.child(
            text(format!("Downloading in {}", dest.staging))
                .key(format!("torrent-staging-{tid}"))
                .font(t::SMALL)
                .color(pal.muted)
                .wrap_anywhere(),
        );
    } else if advanced && !t.download_location.is_empty() && (dest.primary.is_empty() || t.moving) {
        content = content.child(
            text(format!("Current folder · {}", t.download_location))
                .key(format!("torrent-folder-{tid}"))
                .font(t::SMALL)
                .color(pal.muted)
                .wrap_anywhere(),
        );
    }

    let mut card_row = row()
        .w_full()
        .gap(if narrow { 10.0 } else { 14.0 })
        .child(sleeve)
        .child(content);
    card_row = if narrow {
        card_row.items_start()
    } else {
        card_row.items_center()
    };

    let mut card = col()
        .key(format!("torrent-card-{}", t.torrent_id))
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .radius(15.0)
        .fill(pal.card)
        .border(1.0, pal.border_card)
        .child(card_row);

    if menu_open {
        let disabled = t.moving || t.deletion_pending || any_busy;
        let mut menu = col()
            .w_full()
            .gap(6.0)
            .child(el().w_full().h(1.0).fill(pal.border_card));
        let menu_row = || {
            if narrow {
                col().w_full().gap(6.0)
            } else {
                row().w_full().gap(6.0)
            }
        };
        let menu_button = |button: El| {
            if narrow {
                button.w_full()
            } else {
                button.w(0.0).grow(1.0)
            }
        };
        let mut first_buttons: Vec<El> = Vec::new();
        if !d.show_advanced {
            let detail_label = if details {
                "Hide details"
            } else {
                "View details"
            };
            first_buttons.push(menu_button(download_button(
                format!("torrent-details-{tid}"),
                (&INFO_ICON, DownloadButton::Standard),
                detail_label,
                format!("{detail_label} for {a11y_name}"),
                false,
                pal,
                |s, _| s.downloads.show_details = !s.downloads.show_details,
            )));
        }
        if d.move_enabled {
            let id = tid.clone();
            first_buttons.push(menu_button(download_button(
                format!("torrent-move-{tid}"),
                (&MOVE_ICON, DownloadButton::Standard),
                "Move download",
                format!("Move {a11y_name}"),
                disabled || has_recovery,
                pal,
                move |s, _| s.open_move_dialog(id.clone()),
            )));
        }
        if !first_buttons.is_empty() {
            let mut first = menu_row();
            for btn in first_buttons {
                first = first.child(btn);
            }
            menu = menu.child(first);
        }
        let keep = tid.clone();
        let delete = tid.clone();
        let last = menu_row()
            .child(menu_button(download_button(
                format!("torrent-remove-{tid}"),
                (&REMOVE_ICON, DownloadButton::Standard),
                "Remove from Downloads",
                format!("Remove {a11y_name} from Downloads and keep files"),
                disabled,
                pal,
                move |s, _| s.request_remove_download(keep.clone(), false),
            )))
            .child(menu_button(download_button(
                format!("torrent-delete-{tid}"),
                (&TRASH_ICON, DownloadButton::Danger),
                "Delete files",
                format!("Delete files for {a11y_name}"),
                disabled,
                pal,
                move |s, _| s.request_remove_download(delete.clone(), true),
            )));
        menu = menu.child(last);
        card = card.child(menu);
    }

    if has_recovery {
        let mut rec = col()
            .key(format!("torrent-recovery-{}", t.torrent_id))
            .w_full()
            .padding(12.0)
            .gap(8.0)
            .radius(8.0)
            .fill(pal.surface)
            .border(1.0, pal.border_card)
            .child(
                text("Reconcile the files in both folders first, then choose the folder to use. Both folders will be kept and the chosen files rechecked.")
                    .font(t::SMALL)
                    .color(pal.green)
                    .wrap(),
            );
        if t.recovery_metadata_fetching {
            rec = rec.child(
                text("Fetching torrent metadata. Choose the folder again when it is ready.")
                    .role("status")
                    .font(t::SMALL)
                    .color(pal.muted)
                    .wrap(),
            );
        }
        if !t.recovery_metadata_error.is_empty() {
            rec = rec.child(
                text(t.recovery_metadata_error.clone())
                    .role("alert")
                    .font(t::SMALL)
                    .color(pal.error_text)
                    .wrap(),
            );
        }
        for (idx, path) in t.recovery_paths.iter().enumerate() {
            let choice = if idx == 0 { "source" } else { "destination" };
            let tid_c = tid.clone();
            let path_c = path.clone();
            rec = rec.child(
                row()
                    .key(format!("recovery-row-{choice}"))
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        text(path.clone())
                            .font(t::SMALL)
                            .color(pal.muted)
                            .wrap_anywhere()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(compact_button(
                        format!("torrent-recover-{}-{}", t.torrent_id, choice),
                        "Use this folder",
                        format!("Use {choice} folder {path} for {a11y_name}"),
                        any_busy || t.deletion_pending || t.recovery_metadata_fetching,
                        false,
                        pal,
                        move |s, _| {
                            s.request_recover_storage(tid_c.clone(), choice, path_c.clone())
                        },
                    )),
            );
        }
        card = card.child(rec);
    }

    if d.moving
        .as_ref()
        .is_some_and(|mv| mv.torrent_id == t.torrent_id)
    {
        card = card.child(move_download_card(s, false, pal, overlays));
    }

    if let Some(confirm) = &d.confirm {
        match confirm {
            ConfirmDownloadAction::Remove {
                torrent_id,
                name,
                delete_files,
            } if torrent_id == &t.torrent_id => {
                let (bg, border, fg, proceed_label, proceed_a11y, prompt) = if *delete_files {
                    (
                        pal.error_bg,
                        pal.error_border,
                        pal.error_text,
                        "Delete files",
                        format!("Confirm delete files for {name}"),
                        format!("Permanently delete the downloaded files for {name} and remove it from Downloads? This cannot be undone."),
                    )
                } else {
                    (
                        pal.surface,
                        pal.border_input,
                        pal.green,
                        "Remove from Downloads",
                        format!("Remove {name} and keep files"),
                        format!("Remove {name} from Downloads? The transfer will stop and the files will stay on disk."),
                    )
                };
                let mut banner = col()
                    .key("confirm-delete-banner")
                    .role("alert")
                    .w_full()
                    .padding(12.0)
                    .gap(8.0)
                    .radius(8.0)
                    .fill(bg)
                    .border(1.0, border)
                    .child(text(prompt).font(t::SMALL).color(fg).wrap_anywhere());
                if !t.download_location.is_empty() {
                    banner = banner.child(
                        text(t.download_location.clone())
                            .key("confirm-delete-folder")
                            .font(t::SMALL)
                            .color(if *delete_files {
                                pal.error_text
                            } else {
                                pal.muted
                            })
                            .wrap_anywhere(),
                    );
                }
                banner = banner.child(
                    row()
                        .gap(8.0)
                        .flex_wrap()
                        .child(compact_button(
                            "confirm-delete-proceed",
                            proceed_label,
                            proceed_a11y,
                            any_busy,
                            *delete_files,
                            pal,
                            |s, _| s.confirm_pending_action(),
                        ))
                        .child(compact_button(
                            "confirm-delete-cancel",
                            "Cancel",
                            format!("Cancel removal of {name}"),
                            any_busy,
                            false,
                            pal,
                            |s, _| s.cancel_confirm_action(),
                        )),
                );
                card = card.child(banner);
            }
            ConfirmDownloadAction::RecoverStorage {
                torrent_id,
                name,
                path,
                ..
            } if torrent_id == &t.torrent_id => {
                card = card.child(
                    col()
                        .key("confirm-recover-banner")
                        .role("alert")
                        .w_full()
                        .padding(12.0)
                        .gap(8.0)
                        .radius(8.0)
                        .fill(pal.surface)
                        .border(1.0, pal.border_input)
                        .child(
                            text(format!(
                                "Have you reconciled files for {name} in both folders? Use {path} and recheck its files? Both folders will be kept."
                            ))
                            .font(t::SMALL)
                            .color(pal.green)
                            .wrap(),
                        )
                        .child(
                            row()
                                .gap(8.0)
                                .child(compact_button(
                                    "confirm-recover-proceed",
                                    "Use this folder",
                                    format!("Confirm using folder {path} for {name}"),
                                    any_busy,
                                    false,
                                    pal,
                                    |s, _| s.confirm_pending_action(),
                                ))
                                .child(compact_button(
                                    "confirm-recover-cancel",
                                    "Cancel",
                                    format!("Cancel folder recovery for {name}"),
                                    any_busy,
                                    false,
                                    pal,
                                    |s, _| s.cancel_confirm_action(),
                                )),
                        ),
                );
            }
            _ => {}
        }
    }

    card
}

fn settings_panel(
    s: &AppState,
    pad_x: f32,
    narrow: bool,
    pal: &'static Colors,
    overlays: &mut Vec<El>,
) -> El {
    let mut inner = col().key("options-page").w_full().gap(16.0);

    if !s.error.is_empty() {
        inner = inner.child(error_banner("tray-error", &s.error, pal));
    }

    if !s.ready {
        let msg = if !s.error.is_empty() {
            "Settings are unavailable until Couch Cue starts."
        } else {
            "Waiting for Couch Cue to start…"
        };
        inner = inner.child(
            text(msg)
                .key("settings-waiting")
                .role("status")
                .font(t::BODY)
                .color(pal.muted),
        );
    } else {
        inner = inner
            .child(
                text("Settings")
                    .key("settings-title")
                    .font(t::SETTINGS_H2)
                    .color(pal.green),
            )
            .child(settings_tabs_bar(s, narrow, pal));

        inner = match s.settings_tab {
            SettingsTab::Connections => inner.child(connections_tab(s, pal, overlays)),
            SettingsTab::Folders => inner.child(folders_tab(s, pal)),
            SettingsTab::Downloads => inner.child(downloads_tab(s, narrow, pal, overlays)),
            SettingsTab::Credits => inner.child(credits_tab(pal)),
        };

        if matches!(
            s.settings_tab,
            SettingsTab::Folders | SettingsTab::Downloads
        ) && s.options.loaded
        {
            inner = inner.child(options_save_bar(s, pal));
        }
    }

    if !s.toast.is_empty() {
        inner = inner.child(
            text(s.toast.clone())
                .key("tray-message")
                .role("status")
                .font(t::SMALL)
                .color(pal.green),
        );
    }

    col()
        .key("main-settings")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(pad_x)
        .pt(20.0)
        .pb(68.0)
        .child(inner)
}

fn settings_tabs_bar(s: &AppState, narrow: bool, pal: &'static Colors) -> El {
    let mut track = row()
        .key("settings-tabs")
        .role("tablist")
        .label("Settings categories")
        .w_full()
        .padding(4.0)
        .gap(4.0)
        .radius(9.0)
        .fill(pal.surface)
        .border(1.0, pal.border_card);

    for (tab_id, label) in SettingsTab::ALL {
        let active = s.settings_tab == tab_id;
        let key = match tab_id {
            SettingsTab::Connections => "settings-tab-connections",
            SettingsTab::Folders => "settings-tab-folders",
            SettingsTab::Downloads => "settings-tab-downloads",
            SettingsTab::Credits => "settings-tab-credits",
        };
        track = track.child(
            el().key(key)
                .role("tab")
                .label(label)
                .a11y_selected(active)
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .h(38.0)
                .px(if narrow { 4.0 } else { 8.0 })
                .center()
                .radius(6.0)
                .fill(if active {
                    pal.primary_fill
                } else {
                    Color::TRANSPARENT
                })
                .hover(if active {
                    pal.primary_hover
                } else {
                    pal.surface_hover
                })
                .cursor(Cursor::Pointer)
                .focus_ring(2.0, 2.0, pal.focus_ring)
                .on_press(move |s: &mut AppState| s.switch_settings_tab(tab_id))
                .child(
                    text(label)
                        .font(if active { t::BUTTON_PRIMARY } else { t::BUTTON })
                        .color(if active { pal.on_primary } else { pal.muted })
                        .a11y_hidden(),
                ),
        );
    }
    track
}

fn connections_tab(s: &AppState, pal: &'static Colors, overlays: &mut Vec<El>) -> El {
    let c = &s.connections;
    let mut panel = col().key("settings-panel-connections").w_full().gap(14.0);

    panel = panel.child(text("Connections").font(t::SETTINGS_H3).color(pal.green));

    if !c.error.is_empty() {
        let mut err_row = row().items_center().gap(8.0).flex_wrap().child(
            text(c.error.clone())
                .key("connections-error")
                .role("alert")
                .font(t::BODY)
                .color(pal.error_text)
                .wrap(),
        );
        if c.snapshot.is_none() {
            err_row = err_row.child(text_link_button(
                "connections-retry",
                "Retry",
                pal,
                |s, _| {
                    s.load_connections();
                },
            ));
        }
        panel = panel.child(err_row);
    }

    let Some(snap) = &c.snapshot else {
        let status = if !c.error.is_empty() {
            "Could not load connections."
        } else {
            "Loading connections…"
        };
        return panel.child(text(status).role("status").font(t::BODY).color(pal.muted));
    };

    let summary = format!(
        "Prowlarr: {} · TMDB: {}",
        if snap.prowlarr_configured {
            "configured"
        } else {
            "setup needed"
        },
        if snap.tmdb_configured {
            "configured"
        } else {
            "setup needed"
        },
    );
    let source_summary = format!(
        "Current release source: {}. YTS provides movies; TV downloads need Prowlarr or a manual magnet.",
        if snap.effective_release_provider == "prowlarr" {
            "Prowlarr"
        } else {
            "YTS"
        }
    );

    panel = panel
        .child(text(summary).font(t::BODY).color(pal.muted).wrap())
        .child(text(source_summary).font(t::BODY).color(pal.muted).wrap());

    let provider_options: &[(&str, &str)] = &[
        ("auto", "Automatic"),
        ("yts", "YTS"),
        ("prowlarr", "Prowlarr"),
    ];
    panel = panel.child(
        field_group(
            "field-release-provider",
            "Release source",
            select_dropdown(
                s,
                DropdownId::ReleaseProvider,
                "integration-provider",
                "Release source",
                &c.release_provider,
                provider_options,
                c.busy,
                pal,
                |s, val| s.connections.release_provider = val.to_string(),
                overlays,
            ),
            Some("Automatic uses configured Prowlarr while it is reachable, otherwise YTS. YTS needs no API key or TMDB setup. Save to apply, then return to Discover."),
            pal,
        ),
    );

    let url_controlled = c.is_controlled("prowlarrUrl");
    let url_label = if url_controlled {
        "Prowlarr URL — controlled by environment"
    } else {
        "Prowlarr URL"
    };
    panel = panel.child(field_group(
        "field-prowlarr-url",
        url_label,
        styled_text_input(
            "integration-url",
            url_label,
            &c.prowlarr_url,
            "http://localhost:9696",
            c.busy || url_controlled,
            pal,
            |s: &mut AppState| &mut s.connections.prowlarr_url,
        ),
        None,
        pal,
    ));

    let pk_controlled = c.is_controlled("prowlarrApiKey");
    let pk_label = format!(
        "Prowlarr API key {}{}",
        if snap.prowlarr_api_key_set {
            "(set)"
        } else {
            "(not set)"
        },
        if pk_controlled {
            " — controlled by environment"
        } else {
            ""
        }
    );
    panel = panel.child(secret_credential_group(
        s,
        "field-prowlarr-key",
        &pk_label,
        DropdownId::ProwlarrKeyAction,
        "integration-prowlarrApiKey-action",
        "integration-prowlarrApiKey-input",
        "New Prowlarr API key",
        c.prowlarr_key_action,
        &c.prowlarr_key_secret,
        c.busy || pk_controlled,
        pal,
        |s, act| {
            s.connections.prowlarr_key_action = act;
            s.connections.prowlarr_key_secret.clear_and_hide();
        },
        |s: &mut AppState| &mut s.connections.prowlarr_key_secret,
        overlays,
    ));

    let mut indexer_help = col().gap(4.0).child(
        text("Separate IDs with commas; leave blank for all enabled torrent indexers.")
            .font(t::SMALL)
            .color(pal.muted)
            .wrap(),
    );
    if !c.indexers.is_empty() {
        let avail = c
            .indexers
            .iter()
            .map(|i| format!("{} ({})", i.name, i.id))
            .collect::<Vec<_>>()
            .join(", ");
        indexer_help = indexer_help.child(
            text(format!("Available: {avail}"))
                .key("available-indexers")
                .font(t::SMALL)
                .color(pal.green)
                .wrap(),
        );
    }
    panel = panel.child(
        col()
            .key("field-indexers")
            .w_full()
            .gap(6.0)
            .child(
                text("Indexer IDs (optional)")
                    .font(t::LABEL)
                    .color(pal.green),
            )
            .child(styled_text_input(
                "integration-indexers",
                "Indexer IDs (optional)",
                &c.prowlarr_indexer_ids,
                "All enabled torrent indexers",
                c.busy,
                pal,
                |s: &mut AppState| &mut s.connections.prowlarr_indexer_ids,
            ))
            .child(indexer_help),
    );

    panel = panel.child(field_group(
        "field-redirect-hosts",
        "Allowed private redirect hosts (advanced)",
        styled_text_input(
            "integration-hosts",
            "Allowed private redirect hosts (advanced)",
            &c.prowlarr_redirect_hosts,
            "Optional hostnames, separated by commas",
            c.busy,
            pal,
            |s: &mut AppState| &mut s.connections.prowlarr_redirect_hosts,
        ),
        Some("Only add private network tracker hosts you trust."),
        pal,
    ));

    let tk_controlled = c.is_controlled("tmdbReadAccessToken");
    let tk_label = format!(
        "TMDB API key or Read Access Token {}{}",
        if snap.tmdb_read_access_token_set {
            "(set)"
        } else {
            "(not set)"
        },
        if tk_controlled {
            " — controlled by environment"
        } else {
            ""
        }
    );
    panel = panel.child(secret_credential_group(
        s,
        "field-tmdb-token",
        &tk_label,
        DropdownId::TmdbTokenAction,
        "integration-tmdbReadAccessToken-action",
        "integration-tmdbReadAccessToken-input",
        "New TMDB API key or Read Access Token",
        c.tmdb_action,
        &c.tmdb_secret,
        c.busy || tk_controlled,
        pal,
        |s, act| {
            s.connections.tmdb_action = act;
            s.connections.tmdb_secret.clear_and_hide();
        },
        |s: &mut AppState| &mut s.connections.tmdb_secret,
        overlays,
    ));

    panel = panel
        .child(
            text("Accepts the API Key (v3 auth) or API Read Access Token from your TMDB account. Choose Replace, paste it, then Save connections or Test TMDB. Configured TMDB supplies movie browsing with either release source.")
                .font(t::SMALL)
                .color(pal.muted)
                .wrap(),
        )
        .child(
            text("Testing saves these connection settings first, then tests the saved configuration.")
                .font(t::SMALL)
                .color(pal.muted)
                .wrap(),
        )
        .child(
            row()
                .key("connections-actions")
                .gap(8.0)
                .flex_wrap()
                .child(primary_button(
                    "save-connections",
                    "Save connections",
                    c.busy,
                    pal,
                    |s, _| s.save_or_test_connections(None),
                ))
                .child(secondary_button(
                    "test-prowlarr",
                    "Test Prowlarr",
                    c.busy,
                    pal,
                    |s, _| s.save_or_test_connections(Some("prowlarr")),
                ))
                .child(secondary_button(
                    "test-tmdb",
                    "Test TMDB",
                    c.busy,
                    pal,
                    |s, _| s.save_or_test_connections(Some("tmdb")),
                )),
        );

    if c.busy {
        panel = panel.child(
            text("Saving connection settings…")
                .key("connections-busy")
                .role("status")
                .font(t::BODY)
                .color(pal.muted),
        );
    }
    if !c.message.is_empty() {
        panel = panel.child(
            text(c.message.clone())
                .key("connections-status")
                .role("status")
                .font(t::BODY)
                .color(pal.green)
                .wrap(),
        );
    }

    panel = panel.child(
        row()
            .items_center()
            .gap(12.0)
            .flex_wrap()
            .child(text("Paired devices").font(t::SETTINGS_H3).color(pal.green))
            .child(secondary_button(
                "refresh-devices",
                "Refresh",
                s.devices_busy,
                pal,
                |s, _| s.update_devices(None),
            )),
    );
    if !s.devices_error.is_empty() {
        panel = panel.child(
            text(s.devices_error.clone())
                .role("alert")
                .color(pal.error_text)
                .wrap(),
        );
    } else if s.devices_busy || s.devices.is_empty() {
        panel = panel.child(
            text(if s.devices_busy {
                "Updating devices…"
            } else {
                "No remembered devices."
            })
            .font(t::BODY)
            .color(pal.muted),
        );
    }
    for device in &s.devices {
        let id = device.device_id.clone();
        panel = panel.child(
            col()
                .gap(6.0)
                .child(
                    text(device.label.clone())
                        .font(t::LABEL)
                        .color(pal.green)
                        .wrap(),
                )
                .child(
                    text(format!(
                        "Paired {} · Last seen {}",
                        device.created_at, device.last_seen_at
                    ))
                    .font(t::SMALL)
                    .color(pal.muted)
                    .wrap(),
                )
                .child(secondary_button(
                    format!("revoke-{id}"),
                    "Revoke",
                    s.devices_busy,
                    pal,
                    move |s, _| s.update_devices(Some(id.clone())),
                )),
        );
    }
    panel
}

fn folders_tab(s: &AppState, pal: &'static Colors) -> El {
    let o = &s.options;
    let locked = o.locked();
    let mut panel = col().key("settings-panel-folders").w_full().gap(14.0);

    if !o.error.is_empty() {
        let mut err_row = row().items_center().gap(8.0).flex_wrap().child(
            text(o.error.clone())
                .key("options-error")
                .role("alert")
                .font(t::BODY)
                .color(pal.error_text)
                .wrap(),
        );
        if !o.loaded {
            err_row = err_row.child(text_link_button("options-reload", "Reload", pal, |s, _| {
                s.load_options();
            }));
        }
        panel = panel.child(err_row);
    }

    if !o.loaded {
        let msg = if !o.error.is_empty() {
            "Could not load options."
        } else {
            "Loading options…"
        };
        return panel.child(text(msg).role("status").font(t::BODY).color(pal.muted));
    }

    panel = panel
        .child(text("Folder locations").font(t::SETTINGS_H3).color(pal.green))
        .child(
            text("Downloads start in the download folder. Completed movies and TV shows move to their selected folders, if set. Folder changes apply to new downloads only; existing downloads keep their destination, including any folder chosen with Move download.")
                .font(t::BODY)
                .color(pal.muted)
                .wrap(),
        );

    panel = panel
        .child(folder_picker_row(
            "folder-download",
            "downloadFolder",
            "Download folder",
            &o.download_folder,
            locked,
            FolderField::Download,
            pal,
            |s: &mut AppState| &mut s.options.download_folder,
        ))
        .child(folder_picker_row(
            "folder-movies",
            "moviesFolder",
            "Movies folder",
            &o.movies_folder,
            locked,
            FolderField::Movies,
            pal,
            |s: &mut AppState| &mut s.options.movies_folder,
        ))
        .child(folder_picker_row(
            "folder-tv",
            "tvFolder",
            "TV Show folder",
            &o.tv_folder,
            locked,
            FolderField::Tv,
            pal,
            |s: &mut AppState| &mut s.options.tv_folder,
        ));

    let mut lib_section = col()
        .key("media-libraries")
        .w_full()
        .gap(10.0)
        .pt(4.0)
        .child(row().child(secondary_button(
            "find-libraries",
            if o.finding {
                "Finding libraries…"
            } else {
                "Find Jellyfin / Plex folders"
            },
            locked,
            pal,
            |s, _| s.find_libraries(),
        )));

    if let Some(libs) = &o.libraries {
        let summary = if !libs.items.is_empty() {
            "Choose a folder below, then Save settings to keep it."
        } else if !libs.servers.is_empty() {
            "Local server data found, but no accessible TV or movie folders were found."
        } else {
            "No local Jellyfin or Plex library data found in the supported locations."
        };
        lib_section = lib_section.child(
            text(summary)
                .role("status")
                .font(t::BODY)
                .color(pal.muted)
                .wrap(),
        );

        for (idx, item) in libs.items.iter().enumerate() {
            let is_tv = item.kind == "tvFolder";
            let kind_label = if is_tv { "TV" } else { "Movies" };
            let path_clone = item.path.clone();
            let card = col()
                .key(format!("library-item-{idx}"))
                .w_full()
                .padding(12.0)
                .gap(6.0)
                .radius(8.0)
                .fill(pal.surface)
                .border(1.0, pal.border_card)
                .child(
                    text(format!("{} · {} · {}", item.source, item.name, kind_label))
                        .font(t::LABEL)
                        .color(pal.green),
                )
                .child(
                    text(item.path.clone())
                        .font(t::SMALL)
                        .color(pal.muted)
                        .wrap_anywhere(),
                )
                .child(row().child(secondary_button(
                    format!("use-library-{idx}"),
                    if is_tv {
                        "Use for TV"
                    } else {
                        "Use for Movies"
                    },
                    locked,
                    pal,
                    move |s: &mut AppState, _| {
                        if is_tv {
                            s.options.tv_folder = TextEdit::new(path_clone.clone());
                        } else {
                            s.options.movies_folder = TextEdit::new(path_clone.clone());
                        }
                        s.options.message =
                            "Folder selected. Save settings to keep it.".to_string();
                    },
                )));
            lib_section = lib_section.child(card);
        }

        for (idx, warning) in libs.warnings.iter().enumerate() {
            lib_section = lib_section.child(
                text(warning.clone())
                    .key(format!("library-warning-{idx}"))
                    .font(t::SMALL)
                    .color(pal.error_text)
                    .wrap(),
            );
        }
    }

    panel.child(lib_section)
}

fn downloads_tab(s: &AppState, narrow: bool, pal: &'static Colors, overlays: &mut Vec<El>) -> El {
    let o = &s.options;
    let locked = o.locked();
    let d = &s.downloads;
    let advanced_toggle = row()
        .key("downloads-advanced-toggle")
        .role("checkbox")
        .label("Show detailed torrent info")
        .a11y_selected(d.show_advanced)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .items_center()
        .gap(7.0)
        .px(6.0)
        .py(6.0)
        .radius(6.0)
        .hover(pal.surface)
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .on_press(|s: &mut AppState| s.toggle_downloads_advanced())
        .child(
            el().size(15.0, 15.0)
                .radius(4.0)
                .center()
                .fill(if d.show_advanced {
                    pal.primary_fill
                } else {
                    pal.card
                })
                .border(
                    1.0,
                    if d.show_advanced {
                        pal.primary_fill
                    } else {
                        pal.border_input
                    },
                )
                .a11y_hidden()
                .child(
                    text(if d.show_advanced { "✓" } else { "" })
                        .font(t::BADGE)
                        .color(pal.on_primary),
                ),
        )
        .child(
            text("Show detailed torrent info")
                .font(t::SMALL)
                .color(if d.show_advanced {
                    pal.green
                } else {
                    pal.muted
                })
                .a11y_hidden(),
        );

    let mut panel = col()
        .key("settings-panel-downloads")
        .w_full()
        .gap(14.0)
        .child(advanced_toggle);

    if !o.error.is_empty() {
        let mut err_row = row().items_center().gap(8.0).flex_wrap().child(
            text(o.error.clone())
                .key("options-error")
                .role("alert")
                .font(t::BODY)
                .color(pal.error_text)
                .wrap(),
        );
        if !o.loaded {
            err_row = err_row.child(text_link_button("options-reload", "Reload", pal, |s, _| {
                s.load_options();
            }));
        }
        panel = panel.child(err_row);
    }

    if !o.loaded {
        let msg = if !o.error.is_empty() {
            "Could not load options."
        } else {
            "Loading options…"
        };
        return panel.child(text(msg).role("status").font(t::BODY).color(pal.muted));
    }

    panel = panel
        .child(
            text("Download limits")
                .font(t::SETTINGS_H3)
                .color(pal.green),
        )
        .child(
            text("Control transfer speeds and how many downloads run at once.")
                .font(t::BODY)
                .color(pal.muted)
                .wrap(),
        );

    let dl_limit = field_group(
        "field-download-limit",
        "Download speed limit (KiB/s)",
        styled_text_input(
            "downloadLimitKiB",
            "Download speed limit (KiB/s)",
            &o.download_limit,
            "0",
            locked,
            pal,
            |s: &mut AppState| &mut s.options.download_limit,
        ),
        Some("0 means unlimited. 1 KiB/s = 1,024 bytes per second."),
        pal,
    );

    let ul_limit = field_group(
        "field-upload-limit",
        "Upload speed limit (KiB/s)",
        styled_text_input(
            "uploadLimitKiB",
            "Upload speed limit (KiB/s)",
            &o.upload_limit,
            "0",
            locked,
            pal,
            |s: &mut AppState| &mut s.options.upload_limit,
        ),
        Some("0 means unlimited. 1 KiB/s = 1,024 bytes per second."),
        pal,
    );

    if narrow {
        panel = panel.child(dl_limit).child(ul_limit);
    } else {
        panel = panel.child(
            row()
                .w_full()
                .gap(16.0)
                .items_start()
                .child(dl_limit.grow(1.0).min_w(0.0))
                .child(ul_limit.grow(1.0).min_w(0.0)),
        );
    }

    panel = panel.child(field_group(
        "field-max-downloads",
        "Simultaneous downloads",
        styled_text_input(
            "maxDownloads",
            "Simultaneous downloads",
            &o.max_downloads,
            "3",
            locked,
            pal,
            |s: &mut AppState| &mut s.options.max_downloads,
        ),
        None,
        pal,
    ));

    panel = panel
        .child(
            text("Sharing")
                .font(t::SETTINGS_H3)
                .color(pal.green)
                .pt(6.0),
        )
        .child(
            text("Choose how long to share files after downloading.")
                .font(t::BODY)
                .color(pal.muted)
                .wrap(),
        );

    let seeding_options: &[(&str, &str)] = &[
        ("ratio", "Share until target ratio"),
        ("unlimited", "Keep sharing"),
        ("stop", "Stop sharing"),
    ];
    panel = panel.child(field_group(
        "field-seeding-mode",
        "After downloading",
        select_dropdown(
            s,
            DropdownId::SeedingMode,
            "seedingMode",
            "After downloading",
            &o.seeding_mode,
            seeding_options,
            locked,
            pal,
            |s, val| {
                s.options.seeding_mode = val.to_string();
                s.options.message.clear();
            },
            overlays,
        ),
        Some("Sharing uploads downloaded files to other people."),
        pal,
    ));

    if o.seeding_mode == "ratio" {
        panel = panel.child(field_group(
            "field-seed-ratio",
            "Target share ratio",
            styled_text_input(
                "seedRatio",
                "Target share ratio",
                &o.seed_ratio,
                "1",
                locked,
                pal,
                |s: &mut AppState| &mut s.options.seed_ratio,
            ),
            Some("A ratio of 1 means you have uploaded as much as you downloaded. Downloads pause at the target. Choose Resume to keep sharing beyond it."),
            pal,
        ));
    }

    panel
}

fn options_save_bar(s: &AppState, pal: &'static Colors) -> El {
    let o = &s.options;
    let mut bar = col()
        .key("settings-save")
        .w_full()
        .pt(18.0)
        .gap(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], pal.border_card)
        .child(row().child(primary_button(
            "save-settings",
            if o.saving {
                "Saving…"
            } else {
                "Save settings"
            },
            o.locked(),
            pal,
            |s, _| s.save_options(),
        )))
        .child(
            text("Saves folder and download preferences across both tabs.")
                .font(t::SMALL)
                .color(pal.muted),
        );

    if !o.message.is_empty() {
        bar = bar.child(
            text(o.message.clone())
                .key("options-status")
                .role("status")
                .font(t::BODY)
                .color(pal.green)
                .wrap(),
        );
    }
    bar
}

fn credits_tab(pal: &'static Colors) -> El {
    col()
        .key("settings-panel-credits")
        .w_full()
        .gap(12.0)
        .child(text("Credits").font(t::SETTINGS_H3).color(pal.green))
        .child(
            row()
                .items_center()
                .flex_wrap()
                .child(text("Movie data from ").font(t::BODY).color(pal.muted))
                .child(external_link(
                    "link-tmdb",
                    "TMDB",
                    "https://www.themoviedb.org",
                    pal,
                ))
                .child(text(".").font(t::BODY).color(pal.muted)),
        )
        .child(
            text("This product uses the TMDB API but is not endorsed or certified by TMDB.")
                .font(t::BODY)
                .color(pal.muted)
                .wrap(),
        )
        .child(
            row()
                .items_center()
                .flex_wrap()
                .child(text("TV data from ").font(t::BODY).color(pal.muted))
                .child(external_link(
                    "link-tvmaze",
                    "TVmaze",
                    "https://www.tvmaze.com",
                    pal,
                ))
                .child(text(", licensed under ").font(t::BODY).color(pal.muted))
                .child(external_link(
                    "link-cc",
                    "CC BY-SA 4.0",
                    "https://creativecommons.org/licenses/by-sa/4.0/",
                    pal,
                ))
                .child(text(".").font(t::BODY).color(pal.muted)),
        )
}

fn settings_gear_button(s: &AppState, pal: &'static Colors) -> El {
    let active = s.view == ViewTab::Settings;

    el().key("nav-settings")
        .role("button")
        .label("Settings")
        .checked(active)
        .help(if active { "Close settings" } else { "Settings" })
        .size(36.0, 36.0)
        .center()
        .focusable(true)
        .cursor(Cursor::Pointer)
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .on_press(|s: &mut AppState| s.toggle_settings())
        .child(
            icon(&SETTINGS_GEAR_ICON, 18.0)
                .color(if active { pal.green } else { pal.muted })
                .a11y_hidden(),
        )
}

// --- Shared Couch Cue UI Controls ---

fn error_banner(key: &'static str, msg: &str, pal: &'static Colors) -> El {
    el().key(key)
        .role("alert")
        .w_full()
        .padding(14.0)
        .radius(8.0)
        .fill(pal.error_bg)
        .border(1.0, pal.error_border)
        .child(
            text(msg.to_string())
                .font(t::BODY)
                .color(pal.error_text)
                .wrap(),
        )
}

fn field_group(
    key: &'static str,
    label: &str,
    control: El,
    help: Option<&str>,
    pal: &'static Colors,
) -> El {
    let mut g = col()
        .key(key)
        .w_full()
        .gap(6.0)
        .child(text(label.to_string()).font(t::LABEL).color(pal.green))
        .child(control);
    if let Some(help_text) = help {
        g = g.child(text(help_text).font(t::SMALL).color(pal.muted).wrap());
    }
    g
}

#[allow(clippy::too_many_arguments)]
fn folder_picker_row(
    group_key: &'static str,
    input_key: &'static str,
    label: &'static str,
    edit: &TextEdit,
    locked: bool,
    field: FolderField,
    pal: &'static Colors,
    access: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> El {
    let browse_key = match field {
        FolderField::Download => "browse-download",
        FolderField::Movies => "browse-movies",
        FolderField::Tv => "browse-tv",
    };
    col()
        .key(group_key)
        .w_full()
        .gap(6.0)
        .child(text(label).font(t::LABEL).color(pal.green))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    styled_text_input(
                        input_key,
                        label,
                        edit,
                        "Select a folder on the PC",
                        locked,
                        pal,
                        access,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(secondary_button(
                    browse_key,
                    "Browse PC",
                    locked,
                    pal,
                    move |s, tx| s.browse_folder(field, tx),
                )),
        )
}

#[allow(clippy::too_many_arguments)]
fn secret_credential_group(
    s: &AppState,
    group_key: &'static str,
    label: &str,
    dropdown_id: DropdownId,
    select_key: &'static str,
    input_key: &'static str,
    input_label: &'static str,
    action: SecretAction,
    secret: &rune::SecretInput,
    disabled: bool,
    pal: &'static Colors,
    on_action: impl Fn(&mut AppState, SecretAction) + Copy + 'static,
    access: impl for<'a> Fn(&'a mut AppState) -> &'a mut rune::SecretInput + 'static,
    overlays: &mut Vec<El>,
) -> El {
    let options: &[(&str, &str)] = &[
        ("keep", "Keep current"),
        ("replace", "Replace"),
        ("clear", "Clear"),
    ];
    let mut g = col()
        .key(group_key)
        .w_full()
        .gap(8.0)
        .child(text(label.to_string()).font(t::LABEL).color(pal.green))
        .child(select_dropdown(
            s,
            dropdown_id,
            select_key,
            label,
            action.as_str(),
            options,
            disabled,
            pal,
            move |s, val| {
                let next = match val {
                    "replace" => SecretAction::Replace,
                    "clear" => SecretAction::Clear,
                    _ => SecretAction::Keep,
                };
                on_action(s, next);
            },
            overlays,
        ));

    if action == SecretAction::Replace {
        let mut field = secret_input(secret, t::INPUT)
            .key(input_key)
            .label(input_label)
            .w_full()
            .h(40.0)
            .px(11.0)
            .align_y(Align::Center)
            .color(pal.green)
            .caret(pal.green, pal.selection.alpha(0.2))
            .placeholder("Paste credential", pal.muted.alpha(0.6))
            .radius(6.0)
            .fill(if disabled {
                pal.input_disabled
            } else {
                pal.card
            })
            .border(1.0, pal.border_input)
            .disabled(disabled)
            .focus_ring(1.5, 1.0, pal.green);
        if !disabled {
            field = field.on_secret_edit(access);
        }
        g = g.child(field);
    }

    g
}

fn styled_text_input(
    key: &'static str,
    label: &str,
    edit: &TextEdit,
    placeholder: &'static str,
    disabled: bool,
    pal: &'static Colors,
    access: impl for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit + 'static,
) -> El {
    let mut field = text_input(edit, t::INPUT)
        .key(key)
        .label(label.to_string())
        .single_line()
        .w_full()
        .h(40.0)
        .px(11.0)
        .align_y(Align::Center)
        .color(if disabled { pal.muted } else { pal.green })
        .caret(pal.green, pal.selection.alpha(0.2))
        .placeholder(placeholder, pal.muted.alpha(0.6))
        .radius(6.0)
        .fill(if disabled {
            pal.input_disabled
        } else {
            pal.card
        })
        .border(1.0, pal.border_input)
        .disabled(disabled)
        .read_only(disabled)
        .focus_ring(1.5, 1.0, pal.green);
    if !disabled {
        field = field.on_edit(access);
    }
    field
}

#[allow(clippy::too_many_arguments)]
fn select_dropdown(
    s: &AppState,
    id: DropdownId,
    trigger_key: &'static str,
    label: &str,
    current_value: &str,
    options: &'static [(&'static str, &'static str)],
    disabled: bool,
    pal: &'static Colors,
    on_choose: impl Fn(&mut AppState, &'static str) + Copy + 'static,
    overlays: &mut Vec<El>,
) -> El {
    let is_open = s.open_dropdown == Some(id) && !disabled;
    let current_label = options
        .iter()
        .find(|(v, _)| *v == current_value)
        .map(|(_, l)| *l)
        .unwrap_or(current_value);

    let mut trigger = row()
        .key(trigger_key)
        .role("combobox")
        .label(label.to_string())
        .w_full()
        .h(40.0)
        .px(11.0)
        .items_center()
        .justify_between()
        .radius(6.0)
        .fill(if disabled {
            pal.input_disabled
        } else {
            pal.card
        })
        .border(1.0, if is_open { pal.green } else { pal.border_input })
        .disabled(disabled)
        .focusable(!disabled)
        .cursor(if disabled {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .child(
            text(current_label)
                .font(t::INPUT)
                .color(if disabled { pal.muted } else { pal.green })
                .a11y_hidden(),
        )
        .child(
            text(if is_open { "▴" } else { "▾" })
                .font(t::SMALL)
                .color(pal.muted)
                .a11y_hidden(),
        );

    if !disabled {
        trigger = trigger
            .hover(pal.surface)
            .on_press(move |s: &mut AppState| {
                s.toggle_dropdown(id);
            });
    }

    if is_open {
        overlays.push(
            el().key(format!("{trigger_key}-backdrop"))
                .w_full()
                .h_full()
                .anchored_backdrop(trigger_key)
                .on_press(|s: &mut AppState| s.open_dropdown = None),
        );

        let mut menu = col()
            .key(format!("{trigger_key}-menu"))
            .role("listbox")
            .min_w(240.0)
            .padding(4.0)
            .gap(2.0)
            .radius(8.0)
            .fill(pal.card)
            .border(1.0, pal.border_input)
            .shadow(6.0, 18.0, Color::BLACK.alpha(0.14))
            .anchored_fit(trigger_key, Side::Bottom, Align::Start, 4.0);

        for (val, opt_label) in options {
            let selected = *val == current_value;
            let chosen_val = *val;
            menu = menu.child(
                row()
                    .key(format!("{trigger_key}-opt-{chosen_val}"))
                    .role("option")
                    .label(*opt_label)
                    .a11y_selected(selected)
                    .focusable(true)
                    .w_full()
                    .h(34.0)
                    .px(10.0)
                    .items_center()
                    .justify_between()
                    .radius(5.0)
                    .fill(if selected {
                        pal.surface
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover(pal.surface_hover)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState| {
                        on_choose(s, chosen_val);
                        s.open_dropdown = None;
                    })
                    .child(
                        text(*opt_label)
                            .font(if selected {
                                t::DROPDOWN_ITEM_ACTIVE
                            } else {
                                t::DROPDOWN_ITEM
                            })
                            .color(pal.green)
                            .a11y_hidden(),
                    )
                    .child(
                        text(if selected { "✓" } else { "" })
                            .font(t::SMALL)
                            .color(pal.green)
                            .a11y_hidden(),
                    ),
            );
        }

        overlays.push(menu);
    }

    trigger
}

fn primary_button(
    key: impl Into<String>,
    label: &'static str,
    disabled: bool,
    pal: &'static Colors,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let mut btn = row()
        .key(key.into())
        .role("button")
        .label(label)
        .h(42.0)
        .px(18.0)
        .center()
        .radius(6.0)
        .fill(pal.primary_fill)
        .border(1.0, pal.primary_fill)
        .disabled(disabled)
        .opacity(if disabled { 0.5 } else { 1.0 })
        .focusable(!disabled)
        .cursor(if disabled {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .child(
            text(label)
                .font(t::BUTTON_PRIMARY)
                .color(pal.on_primary)
                .a11y_hidden(),
        );
    if !disabled {
        btn = btn.hover(pal.primary_hover).on_press(on_press);
    }
    btn
}

fn secondary_button(
    key: impl Into<String>,
    label: &'static str,
    disabled: bool,
    pal: &'static Colors,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let mut btn = row()
        .key(key.into())
        .role("button")
        .label(label)
        .h(40.0)
        .px(16.0)
        .center()
        .radius(6.0)
        .fill(Color::TRANSPARENT)
        .border(1.0, pal.border_input)
        .disabled(disabled)
        .opacity(if disabled { 0.5 } else { 1.0 })
        .focusable(!disabled)
        .cursor(if disabled {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .child(text(label).font(t::BUTTON).color(pal.green).a11y_hidden());
    if !disabled {
        btn = btn.hover(pal.secondary_hover).on_press(on_press);
    }
    btn
}

#[allow(clippy::too_many_arguments)]
fn compact_button(
    key: impl Into<String>,
    label: &'static str,
    a11y_label: impl Into<String>,
    disabled: bool,
    danger: bool,
    pal: &'static Colors,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let fg = if danger { pal.error_text } else { pal.green };
    let border = if danger {
        pal.error_border
    } else {
        pal.border_input
    };
    let hover = if danger {
        pal.danger_hover
    } else {
        pal.secondary_hover
    };
    let mut btn = row()
        .key(key.into())
        .role("button")
        .label(a11y_label.into())
        .h(32.0)
        .px(11.0)
        .center()
        .radius(6.0)
        .fill(Color::TRANSPARENT)
        .border(1.0, border)
        .disabled(disabled)
        .opacity(if disabled { 0.5 } else { 1.0 })
        .focusable(!disabled)
        .cursor(if disabled {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .child(text(label).font(t::BUTTON_COMPACT).color(fg).a11y_hidden());
    if !disabled {
        btn = btn.hover(hover).on_press(on_press);
    }
    btn
}

fn text_link_button(
    key: &'static str,
    label: &'static str,
    pal: &'static Colors,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(4.0)
        .py(2.0)
        .radius(4.0)
        .hover(pal.surface)
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .on_press(on_press)
        .child(
            text(label)
                .font(t::BODY_STRONG)
                .color(pal.green)
                .a11y_hidden(),
        )
}

fn external_link(
    key: &'static str,
    label: &'static str,
    url: &'static str,
    pal: &'static Colors,
) -> El {
    el().key(key)
        .role("link")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(1.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], pal.green.alpha(0.65))
        .hover(pal.surface)
        .focus_ring(2.0, 2.0, pal.focus_ring)
        .on_press(move |s: &mut AppState, tx: &mut Tx| s.open_external_url(url, tx))
        .child(
            text(label)
                .font(t::BODY_STRONG)
                .color(pal.green)
                .a11y_hidden(),
        )
}
