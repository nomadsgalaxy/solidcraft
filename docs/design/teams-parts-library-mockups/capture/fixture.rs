//! Scratch-only compositions for design approval. No transport or credentials.
use crate::ui_kit::{self, Button, Item, Menu, MenuAnchor};
use solidcraft_theme::Tokens;

pub fn scene() -> String {
    std::env::var("SOLIDCRAFT_TEAMS_MOCKUP").unwrap_or_default()
}
pub fn source(ui: &mut egui::Ui) {
    let scene = scene();
    if scene.is_empty() {
        return;
    }
    let local = matches!(scene.as_str(), "local" | "connect-url" | "connect-browser" | "connect-keychain" | "connect-expired");
    let label = if local { "This computer" } else { "example.org / Example Team" };
    let response = ui_kit::folder_button(ui, label, ui.available_width(), crate::workspace::tab_accent(&Tokens::get(), "MODEL"));
    crate::scenario::publish_rect("teams:source", response.rect);
    if scene == "source-switch" {
        let items = vec![
            Item::heading("Parts library sources"),
            Item::action("mock.local", "This computer / Example parts", "folder"),
            Item::heading("example.org / alice"),
            Item::action("mock.server", "Server folders", "folder"),
            Item::action("mock.team", "Example Team", "folder").key("current"),
            Item::action("mock.shared", "Shared with me", "folder"),
            Item::action("mock.connect", "Connect to team server…", "settings"),
        ];
        Menu::popup(ui.ctx(), egui::Id::unique("teams-source"), MenuAnchor::Rect(response.rect), &items, true);
    }
    if !local {
        ui_kit::attention_mark(ui.painter(), response.rect, if scene == "disconnected" { None } else { Some(2) });
    }
    if scene == "disconnected" {
        ui_kit::section_heading(ui, "Disconnected");
        ui.label("Can't reach example.org. Last listing shown.");
        ui.horizontal_wrapped(|ui| {
            let _ = ui_kit::button(ui, "Try again", Button::Primary);
            let _ = ui_kit::button(ui, "Account…", Button::Normal);
        });
    }
}
pub fn detail(ui: &mut egui::Ui) {
    if scene() != "detail" {
        return;
    }
    let t = Tokens::get();
    ui.add_space(t.space_8);
    ui.separator();
    ui.scope(|ui| {
        ui_kit::section_heading(ui, "Bracket");
        ui.label("SolidCraft design");
        ui_kit::value_row(ui, "Saved by", "alice");
        ui_kit::value_row(ui, "Updated", "Today, 10:24");
        ui.label("Example Team / Fixture Project / Parts");
        ui.horizontal_wrapped(|ui| {
            let _ = ui_kit::button(ui, "Open", Button::Primary);
            let _ = ui_kit::button(ui, "Insert", Button::Normal);
        });
    });
}
pub fn overlays(ctx: &egui::Context, app: &crate::SolveApp) {
    let scene = scene();
    if scene == "review-note" {
        if let Some(viewport) = app.viewport.rect {
            let content = crate::shell::content_rect(app, viewport);
            let mut free = crate::shell::workspace_content(app, content);
            for card in &app.shell.cards {
                free.min.y = free.top().max(card.bottom()).min(free.bottom());
            }
            if let Some(layout) = &app.viewport.layout {
                free.max.x = free.right().min(layout.axis_view.left()).max(free.left());
            }
            use ui_kit::{StatusItem, StatusKind, StatusPresentation};
            let item = StatusItem {
                id: "team-offline".into(),
                kind: if scene == "review-note" { StatusKind::Mode } else { StatusKind::Attention },
                name: if scene == "review-note" { "Team file" } else { "Offline" }.into(),
                setting: if scene == "review-note" { "example.org" } else { "Not saved" }.into(),
                has_key: true,
                editable: false,
                clear_key: None,
            };
            let _ = ui_kit::viewport_status_row(ctx, free, &[item], &mut StatusPresentation::default(), |ui, _| {
                if scene == "review-note" {
                    ui_kit::value_row(ui, "Server", "example.org");
                    ui_kit::value_row(ui, "Location", "Example Team / Fixture Project / Parts");
                } else {
                    ui.label("Try again when the server is available.");
                }
            });
        }
    }
    if matches!(scene.as_str(), "connect-url" | "connect-browser" | "connect-success" | "connect-keychain" | "connect-expired" | "permission") {
        let _ = ui_kit::Window::new(
            egui::Id::unique("team-connect"),
            "settings",
            if scene == "permission" { "File access" } else { "Connect to team server" },
        )
        .cards(1.5)
        .actions(
            if scene == "connect-url" {
                "Continue in browser"
            } else if scene == "connect-success" {
                "Done"
            } else if scene == "connect-browser" {
                ""
            } else {
                "Try again"
            },
            "Cancel",
            None,
        )
        .show(ctx, true, |ui| {
            if scene != "connect-url" {
                ui_kit::value_row(ui, "Server", "https://example.org");
            }
            match scene.as_str() {
                "connect-url" => {
                    let mut url = "https://example.org".to_owned();
                    let _ = ui_kit::text_row(ui, "Server URL", &mut url, "https://example.org");
                    ui_kit::text(
                        ui,
                        "Sign in securely in your system browser. SolidCraft will return here when you're done.",
                        ui_kit::Text::Note("connect-explain"),
                    );
                }
                "connect-browser" => {
                    ui_kit::section_heading(ui, "Waiting for sign-in");
                    ui_kit::text(ui, "Finish signing in to example.org in your browser.", ui_kit::Text::Note("connect-wait"));
                    let _ = ui_kit::button(ui, "Open browser again", Button::Normal);
                    ui_kit::text(ui, "Cancel stops this sign-in attempt.", ui_kit::Text::Note("connect-cancel"));
                }
                "connect-success" => {
                    ui_kit::section_heading(ui, "Connected");
                    ui_kit::value_row(ui, "Account", "alice@example.org");
                    ui_kit::text(
                        ui,
                        "This device is signed in. You can revoke its access from your account in the browser.",
                        ui_kit::Text::Note("connect-device"),
                    );
                    ui_kit::text(ui, "Open Parts library to browse Example Team.", ui_kit::Text::Note("connect-next"));
                }
                "connect-keychain" => {
                    ui_kit::text(ui, "Unlock your system keychain to keep this device signed in.", ui_kit::Text::Note("connect-keychain"));
                    ui_kit::text(ui, "Your design is still open.", ui_kit::Text::Note("connect-design"));
                }
                "connect-expired" => {
                    ui_kit::text(ui, "Your session expired. Sign in again to save to example.org.", ui_kit::Text::Note("connect-expired"));
                    ui_kit::text(ui, "Your changes are still open.", ui_kit::Text::Note("connect-changes"));
                }
                _ => {
                    ui_kit::text(ui, "You can view this file, but can't download or insert it.", ui_kit::Text::Note("file-access"));
                    ui_kit::text(ui, "Ask a team manager for access.", ui_kit::Text::Note("file-access-next"));
                }
            }
        });
    }
    if scene == "account" {
        if let Some(rect) = crate::scenario::rect_of("titlebar:preferences") {
            let items = vec![
                Item::heading("Team accounts"),
                Item::heading("example.org / alice@example.org"),
                Item::action("mock.manage", "Manage devices in browser…", "settings"),
                Item::action("mock.connect", "Connect to team server…", "folder"),
                Item::action("mock.out", "Sign out of example.org", "close"),
                Item::action("mock.prefs", "Preferences…", "settings"),
            ];
            Menu::popup(ctx, egui::Id::unique("team-account"), MenuAnchor::Rect(rect), &items, true);
        }
    }
    if matches!(scene.as_str(), "open" | "save-as") {
        picker(ctx, scene == "save-as");
    }
}
fn picker(ctx: &egui::Context, save: bool) {
    let title = if save { "Save As" } else { "Open" };
    let draw = |ui: &mut egui::Ui, _: &mut ()| {
        ui_kit::section_heading(ui, "example.org");
        ui.label("Example Team / Fixture Project / Parts");
        ui.horizontal_wrapped(|ui| {
            let _ = ui_kit::button(ui, "Parent", Button::Normal);
            let _ = ui_kit::button(ui, "New folder", Button::Normal);
            let _ = ui_kit::button(ui, "Refresh", Button::Normal);
        });
        ui_kit::name_list(ui, "team-files", &["Name", "Action"], "No files", |list| {
            list.row("fasteners", |r| {
                r.name("Fasteners/");
                r.cell(|ui| {
                    let _ = ui_kit::button(ui, "Browse", Button::Normal);
                });
            });
            for name in ["Bracket.solidcraft", "Spacer.solidcraft"] {
                list.row(name, |r| {
                    r.cell(|ui| {
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(36., 27.), egui::Sense::hover());
                            ui_kit::file_preview(ui, ui.make_persistent_id(name), rect, None, false, 1.0);
                            ui.label(name);
                        });
                    });
                    r.cell(|ui| {
                        let _ = ui_kit::button(ui, if save { "Replace…" } else { "Select" }, Button::Normal);
                    });
                });
            }
        });
        if save {
            let mut name = "Bracket copy.solidcraft".to_owned();
            let _ = ui_kit::text_row(ui, "Name", &mut name, "Design name");
            ui.label("A new copy keeps this location. Replacing a file asks first.");
        }
    };
    let t = Tokens::get();
    let narrow = ctx.content_rect().width() < t.file_nav_width + ui_kit::file_view::FileView::tile_min_width() + t.file_content_inset_x * 2.0;
    if narrow {
        let _ = ui_kit::Window::new(egui::Id::unique("teams-picker"), "folder", title)
            .cards(3.0)
            .actions(if save { "Save Here" } else { "Open" }, "Cancel", None)
            .show_with_left(
                ctx,
                true,
                |ui| {
                    ui_kit::dropdown_menu(ui, "team-picker-navigation", "Fixture Project", |ui| {
                        for name in ["Fixture Project", "Recent", "Shared with me"] {
                            let _ = ui_kit::menu::button(ui, name, "folder");
                        }
                    });
                    draw(ui, &mut ());
                },
                |ui| {
                    let _ = ui_kit::button(ui, "From this computer…", Button::Normal);
                },
            );
        return;
    }
    let pages = [
        ui_kit::WindowPage {
            icon: ui_kit::Icon::Kit("folder"),
            label: "Fixture Project",
            group: Some("Example Team"),
            handle: "teams:project",
            scroll: true,
            draw: &draw,
        },
        ui_kit::WindowPage { icon: ui_kit::Icon::Kit("folder"), label: "Recent", group: None, handle: "teams:recent", scroll: true, draw: &draw },
        ui_kit::WindowPage {
            icon: ui_kit::Icon::Kit("folder"),
            label: "Shared with me",
            group: None,
            handle: "teams:shared",
            scroll: true,
            draw: &draw,
        },
    ];
    let hooks = ui_kit::panel::PageListHooks { header: &|_, _: &mut ()| {}, on_select: &|_, _| {}, sidebar_footer: None };
    let _ = ui_kit::Window::new(egui::Id::unique("teams-picker"), "folder", title)
        .cards(3.0)
        .page_rows(12.)
        .actions(if save { "Save Here" } else { "Open" }, "Cancel", None)
        .show_pages_with_header(ctx, &mut 0, &pages, &mut (), &hooks, |ui| {
            let _ = ui_kit::button(ui, "From this computer…", Button::Normal);
        });
}
