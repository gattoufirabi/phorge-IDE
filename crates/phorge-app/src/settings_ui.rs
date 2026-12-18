//! The Settings window: every option editable live, persisted to TOML.

use egui::{ComboBox, Context, DragValue, Slider, Ui};
use phorge_config::{PanelSide, Settings, Theme};

pub enum SettingsAction {
    None,
    Changed,
    EditFile,
    OpenThemesFolder,
    ManagePlugins,
}

pub fn show(
    ctx: &Context,
    open: &mut bool,
    s: &mut Settings,
    themes: &[Theme],
    icon_packs: &[String],
    errors: &[String],
    project_root: Option<&std::path::Path>,
) -> SettingsAction {
    let before = s.clone();
    let mut action = SettingsAction::None;
    egui::Window::new("Settings")
        .open(open)
        .default_width(460.0)
        .collapsible(false)
        .show(ctx, |ui| {
            for e in errors {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                section(ui, "Appearance", |ui| {
                    ComboBox::from_label("Theme").selected_text(&s.theme).show_ui(ui, |ui| {
                        for t in themes {
                            ui.selectable_value(&mut s.theme, t.name.clone(), &t.name);
                        }
                    });
                    let pack = if s.ui.icon_pack.is_empty() { "Built-in".to_owned() } else { s.ui.icon_pack.clone() };
                    ComboBox::from_label("File icons").selected_text(pack).show_ui(ui, |ui| {
                        ui.selectable_value(&mut s.ui.icon_pack, String::new(), "Built-in");
                        for p in icon_packs {
                            ui.selectable_value(&mut s.ui.icon_pack, p.clone(), p);
                        }
                    })
                    .response
                    .on_hover_text("Icon packs come from plugins (Plugins > Community)");
                    ui.add(Slider::new(&mut s.ui.scale, 0.6..=2.5).text("Interface zoom"));
                    ui.add(Slider::new(&mut s.ui.font_size, 9.0..=24.0).text("Interface font size"));
                    ui.add(Slider::new(&mut s.ui.corner_radius, 0..=12).text("Corner radius"));
                });
                section(ui, "Editor", |ui| {
                    ui.add(Slider::new(&mut s.editor.font_size, 8.0..=32.0).text("Font size"));
                    ui.add(Slider::new(&mut s.editor.tab_size, 1..=8).text("Tab size"));
                    ui.checkbox(&mut s.editor.insert_spaces, "Indent with spaces");
                    ui.checkbox(&mut s.editor.line_numbers, "Line numbers");
                    ui.checkbox(&mut s.editor.highlight_current_line, "Highlight current line");
                    ui.checkbox(&mut s.editor.auto_close_brackets, "Auto-close brackets and quotes");
                    ui.checkbox(&mut s.editor.trim_trailing_whitespace_on_save, "Trim trailing whitespace on save");
                    ui.checkbox(&mut s.editor.ensure_final_newline_on_save, "Ensure final newline on save");
                    ui.checkbox(&mut s.editor.word_wrap, "Soft wrap");
                    ui.checkbox(&mut s.editor.inlay_hints, "Inlay hints (language server)");
                    ui.checkbox(&mut s.editor.format_on_save, "Reformat PHP on save (language server)");
                    ui.horizontal(|ui| {
                        ui.label("Right margin guide (0 = off)");
                        ui.add(DragValue::new(&mut s.editor.ruler_column).range(0..=400));
                    });
                });
                section(ui, "Layout", |ui| {
                    ui.checkbox(&mut s.ui.show_menu_bar, "Toolbar / menu bar");
                    ui.checkbox(&mut s.ui.classic_layout, "Classic layout (full menu bar, panel tabs)");
                    ui.add_enabled_ui(!s.ui.classic_layout, |ui| {
                        ui.checkbox(&mut s.ui.compact_menu, "Compact main menu (☰ button instead of the menu bar)");
                        ui.checkbox(&mut s.ui.check_updates, "Check for Phorge updates at startup");
                    });
                    ui.checkbox(&mut s.ui.show_status_bar, "Status bar");
                    ui.checkbox(&mut s.ui.show_bottom_panel, "Bottom panel");
                    let mut pct = (s.ui.bottom_panel_ratio * 100.0).round();
                    if ui.add(Slider::new(&mut pct, 10.0..=80.0).suffix("%").text("Bottom panel height (% of window)")).changed() {
                        s.ui.bottom_panel_ratio = pct / 100.0;
                    }
                    side(ui, "Project panel", &mut s.ui.show_project_panel, &mut s.ui.project_panel_side);
                    side(ui, "Structure panel", &mut s.ui.show_structure_panel, &mut s.ui.structure_panel_side);
                    ui.checkbox(&mut s.ui.reopen_last_project, "Reopen last project on startup");
                    ui.horizontal(|ui| {
                        ui.label("Open another project in");
                        egui::ComboBox::from_id_salt("open_project_in")
                            .selected_text(match s.ui.open_project_in.as_str() {
                                "current" => "This window",
                                "new" => "A new window",
                                _ => "Ask each time",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut s.ui.open_project_in, "ask".into(), "Ask each time");
                                ui.selectable_value(&mut s.ui.open_project_in, "current".into(), "This window");
                                ui.selectable_value(&mut s.ui.open_project_in, "new".into(), "A new window");
                            });
                    });
                });
                section(ui, "PHP", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("PHP executable");
                        ui.text_edit_singleline(&mut s.php.executable);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Language level");
                        let shown = if s.php.language_level.is_empty() { "From interpreter".to_owned() } else { format!("PHP {}", s.php.language_level) };
                        ComboBox::from_id_salt("php-level").selected_text(shown).show_ui(ui, |ui| {
                            ui.selectable_value(&mut s.php.language_level, String::new(), "From interpreter");
                            for l in ["7.4", "8.0", "8.1", "8.2", "8.3", "8.4", "8.5"] {
                                ui.selectable_value(&mut s.php.language_level, l.to_owned(), format!("PHP {l}"));
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Python executable");
                        ui.text_edit_singleline(&mut s.toolchains.python);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Go executable");
                        ui.text_edit_singleline(&mut s.toolchains.go);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Node executable");
                        ui.text_edit_singleline(&mut s.toolchains.node);
                    });
                    ui.weak("Tip: click the version in the status bar to switch between installed versions.");
                    ui.checkbox(&mut s.php.lint_on_save, "Lint with php -l on save");
                    ui.checkbox(&mut s.php.analyze_on_save, "Run PHPStan / Psalm on save");
                    ui.horizontal(|ui| {
                        ui.label("Analyser");
                        for v in ["auto", "phpstan", "psalm", "none"] {
                            ui.selectable_value(&mut s.php.analyzer, v.to_owned(), v);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Composer");
                        ui.text_edit_singleline(&mut s.php.composer);
                    });
                });
                section(ui, "Terminal & debugger", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Shell");
                        ui.add(egui::TextEdit::singleline(&mut s.terminal.shell).hint_text("default"));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Xdebug port");
                        ui.add(egui::DragValue::new(&mut s.debug.port).range(1..=65535));
                    });
                    ui.label("Path mappings (server path → local folder, relative to the project)");
                    let mut remove = None;
                    for (i, m) in s.debug.path_mappings.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut m.remote).hint_text("/var/www/html").desired_width(180.0));
                            ui.label("→");
                            ui.add(egui::TextEdit::singleline(&mut m.local).hint_text(".").desired_width(140.0));
                            if ui.small_button("✖").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        s.debug.path_mappings.remove(i);
                    }
                    if ui.small_button("+ Add mapping").clicked() {
                        s.debug.path_mappings.push(phorge_config::PathMapping::default());
                    }
                });
                section(ui, "Interpreter (local, Docker, SSH)", |ui| {
                    let i = &mut s.interpreter;
                    ui.horizontal(|ui| {
                        for (k, label) in [("local", "Local"), ("docker-compose", "Docker Compose"), ("docker", "Docker"), ("ssh", "SSH")] {
                            ui.selectable_value(&mut i.kind, k.to_owned(), label);
                        }
                    });
                    egui::Grid::new("interp").num_columns(2).show(ui, |ui| {
                        match i.kind.as_str() {
                            "docker-compose" => {
                                ui.label("Service");
                                ui.add(egui::TextEdit::singleline(&mut i.service).hint_text("app"));
                                ui.end_row();
                            }
                            "docker" => {
                                ui.label("Container");
                                ui.add(egui::TextEdit::singleline(&mut i.container).hint_text("my-app-php-1"));
                                ui.end_row();
                            }
                            "ssh" => {
                                ui.label("Host");
                                ui.add(egui::TextEdit::singleline(&mut i.host).hint_text("user@server"));
                                ui.end_row();
                            }
                            _ => {}
                        }
                        if i.kind != "local" {
                            ui.label("Project root there");
                            ui.add(egui::TextEdit::singleline(&mut i.remote_root).hint_text("/var/www/html"));
                            ui.end_row();
                            ui.label("PHP there");
                            ui.add(egui::TextEdit::singleline(&mut i.php).hint_text("php"));
                            ui.end_row();
                        }
                    });
                    ui.weak(
                        "Running files, tests, Composer, console commands, linting and PHPStan/Psalm use it. \
                         SSH needs key-based login. PHP > Check Interpreter tests the setup.",
                    );
                });
                section(ui, "Database", |ui| {
                    let mut remove = None;
                    for (i, c) in s.database.connections.iter_mut().enumerate() {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            egui::Grid::new(("dbconn", i)).num_columns(2).show(ui, |ui| {
                                ui.label("Name");
                                ui.horizontal(|ui| {
                                    ui.text_edit_singleline(&mut c.name);
                                    if ui.small_button("✖").on_hover_text("Remove").clicked() {
                                        remove = Some(i);
                                    }
                                });
                                ui.end_row();
                                ui.label("Driver");
                                ui.horizontal(|ui| {
                                    for d in ["mysql", "pgsql", "sqlite"] {
                                        ui.selectable_value(&mut c.driver, d.to_owned(), d);
                                    }
                                });
                                ui.end_row();
                                if c.driver != "sqlite" {
                                    ui.label("Host / port");
                                    ui.horizontal(|ui| {
                                        ui.add(egui::TextEdit::singleline(&mut c.host).desired_width(160.0));
                                        ui.add(egui::DragValue::new(&mut c.port).range(0..=65535)).on_hover_text("0: default");
                                    });
                                    ui.end_row();
                                }
                                ui.label(if c.driver == "sqlite" { "File" } else { "Database" });
                                ui.text_edit_singleline(&mut c.database);
                                ui.end_row();
                                if c.driver != "sqlite" {
                                    ui.label("User");
                                    ui.text_edit_singleline(&mut c.user);
                                    ui.end_row();
                                    ui.label("Password env var");
                                    ui.add(egui::TextEdit::singleline(&mut c.password_env).hint_text("e.g. DB_PASSWORD"));
                                    ui.end_row();
                                    ui.label("Password");
                                    ui.add(egui::TextEdit::singleline(&mut c.password).password(true))
                                        .on_hover_text("Saved in plain text in settings.toml; prefer an environment variable");
                                    ui.end_row();
                                }
                                ui.label("");
                                ui.checkbox(&mut c.via_interpreter, "Connect from the project interpreter")
                                    .on_hover_text("Runs the query bridge in the Docker container or on the SSH server set in Settings > PHP interpreter, so hosts like `db` resolve");
                                ui.end_row();
                            });
                        });
                    }
                    if let Some(i) = remove {
                        s.database.connections.remove(i);
                    }
                    if ui.small_button("+ Add connection").clicked() {
                        s.database.connections.push(phorge_config::DbConnection::default());
                    }
                    ui.horizontal(|ui| {
                        ui.label("Row limit");
                        ui.add(egui::DragValue::new(&mut s.database.row_limit).range(1..=100_000));
                    });
                    ui.weak("Queries run through PHP's PDO. A Laravel or Symfony .env connection is added automatically.");
                });
                section(ui, "Deployment (SSH)", |ui| {
                    let mut remove = None;
                    for (i, d) in s.deploy.servers.iter_mut().enumerate() {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            egui::Grid::new(("deploy", i)).num_columns(2).show(ui, |ui| {
                                ui.label("Name");
                                ui.horizontal(|ui| {
                                    ui.text_edit_singleline(&mut d.name);
                                    if ui.small_button("✖").on_hover_text("Remove").clicked() {
                                        remove = Some(i);
                                    }
                                });
                                ui.end_row();
                                ui.label("Host / port");
                                ui.horizontal(|ui| {
                                    ui.add(egui::TextEdit::singleline(&mut d.host).hint_text("user@host or ssh alias").desired_width(180.0));
                                    ui.add(egui::DragValue::new(&mut d.port).range(0..=65535)).on_hover_text("0: default (22)");
                                });
                                ui.end_row();
                                ui.label("Remote folder");
                                ui.text_edit_singleline(&mut d.remote_path);
                                ui.end_row();
                                ui.label("Key file");
                                ui.add(egui::TextEdit::singleline(&mut d.identity_file).hint_text("default keys / agent").desired_width(260.0))
                                    .on_hover_text("Private key passed to ssh -i");
                                ui.end_row();
                                ui.label("SSH options");
                                ui.add(egui::TextEdit::singleline(&mut d.ssh_options).hint_text("e.g. -o ProxyJump=bastion").desired_width(260.0));
                                ui.end_row();
                                ui.label("Project");
                                ui.horizontal(|ui| {
                                    ui.add(egui::TextEdit::singleline(&mut d.project).hint_text("any project").desired_width(220.0));
                                    if let Some(root) = project_root
                                        && ui.small_button("This project").clicked()
                                    {
                                        d.project = root.display().to_string();
                                    }
                                });
                                ui.end_row();
                                ui.label("Excluded");
                                let mut ex = d.excludes.join(", ");
                                if ui.add(egui::TextEdit::singleline(&mut ex).desired_width(260.0)).changed() {
                                    d.excludes = ex.split(',').map(|e| e.trim().to_owned()).filter(|e| !e.is_empty()).collect();
                                }
                                ui.end_row();
                                ui.label("");
                                ui.checkbox(&mut d.upload_on_save, "Upload files when saved");
                                ui.end_row();
                            });
                        });
                    }
                    if let Some(i) = remove {
                        s.deploy.servers.remove(i);
                    }
                    if ui.small_button("+ Add server").clicked() {
                        let mut d = phorge_config::DeployServer::default();
                        if let Some(root) = project_root {
                            d.project = root.display().to_string();
                        }
                        s.deploy.servers.push(d);
                    }
                    ui.weak("Uses ssh, scp and tar with key-based login. The project's own server is used first, then one for any project. Tools > Deployment has the actions.");
                });
                section(ui, "Run configurations", |ui| {
                    let mut remove = None;
                    for (i, c) in s.run.configurations.iter_mut().enumerate() {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            egui::Grid::new(("runcfg", i)).num_columns(2).show(ui, |ui| {
                                ui.label("Name");
                                ui.horizontal(|ui| {
                                    ui.text_edit_singleline(&mut c.name);
                                    if ui.small_button("✖").on_hover_text("Remove").clicked() {
                                        remove = Some(i);
                                    }
                                });
                                ui.end_row();
                                ui.label("Kind");
                                ui.horizontal(|ui| {
                                    for k in ["script", "tests", "command"] {
                                        ui.selectable_value(&mut c.kind, k.to_owned(), k);
                                    }
                                });
                                ui.end_row();
                                if c.kind != "tests" {
                                    ui.label(if c.kind == "command" { "Command" } else { "Script" });
                                    ui.add(egui::TextEdit::singleline(&mut c.target).hint_text(if c.kind == "command" {
                                        "php artisan queue:work"
                                    } else {
                                        "bin/seed.php"
                                    }));
                                    ui.end_row();
                                }
                                ui.label("Arguments");
                                ui.add(egui::TextEdit::singleline(&mut c.args).hint_text(if c.kind == "tests" {
                                    "--testsuite unit"
                                } else {
                                    ""
                                }));
                                ui.end_row();
                                ui.label("Environment");
                                let mut env = c.env.join("; ");
                                if ui.add(egui::TextEdit::singleline(&mut env).hint_text("APP_ENV=testing; DEBUG=1")).changed() {
                                    c.env = env.split(';').map(|e| e.trim().to_owned()).filter(|e| !e.is_empty()).collect();
                                }
                                ui.end_row();
                                if c.kind != "command" {
                                    ui.label("PHP");
                                    ui.add(egui::TextEdit::singleline(&mut c.php).hint_text("default interpreter"));
                                    ui.end_row();
                                }
                                ui.label("Working dir");
                                ui.add(egui::TextEdit::singleline(&mut c.cwd).hint_text("project root"));
                                ui.end_row();
                            });
                        });
                    }
                    if let Some(i) = remove {
                        s.run.configurations.remove(i);
                    }
                    if ui.small_button("+ Add configuration").clicked() {
                        s.run.configurations.push(phorge_config::RunConfiguration::default());
                    }
                    ui.weak("Run them from the Run menu or the palette; Shift+F10 reruns the last one.");
                });
                section(ui, "Language server", |ui| {
                    ui.checkbox(&mut s.lsp.enabled, "Enabled");
                    ui.horizontal(|ui| {
                        ui.label("Command");
                        ui.text_edit_singleline(&mut s.lsp.command);
                    });
                    let mut args = s.lsp.args.join(" ");
                    ui.horizontal(|ui| {
                        ui.label("Arguments");
                        if ui.text_edit_singleline(&mut args).changed() {
                            s.lsp.args = args.split_whitespace().map(String::from).collect();
                        }
                    });
                    ui.weak("e.g. `intelephense --stdio` or `phpactor language-server`. Restart the server to apply.");
                    ui.separator();
                    ui.label("Other languages (started when a matching file is opened)");
                    let mut remove = None;
                    for (i, srv) in s.lsp.servers.iter_mut().enumerate() {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut srv.enabled, "");
                                ui.add(egui::TextEdit::singleline(&mut srv.name).desired_width(110.0).hint_text("name"));
                                ui.add(egui::TextEdit::singleline(&mut srv.command).desired_width(200.0).hint_text("command"));
                                if ui.small_button("×").clicked() {
                                    remove = Some(i);
                                }
                            });
                            let mut args = srv.args.join(" ");
                            let mut exts = srv.extensions.join(", ");
                            ui.horizontal(|ui| {
                                ui.label("Args");
                                if ui.add(egui::TextEdit::singleline(&mut args).desired_width(110.0)).changed() {
                                    srv.args = args.split_whitespace().map(String::from).collect();
                                }
                                ui.label("Extensions");
                                if ui.text_edit_singleline(&mut exts).changed() {
                                    srv.extensions = exts.split(',').map(|e| e.trim().trim_start_matches('.').to_owned()).filter(|e| !e.is_empty()).collect();
                                }
                            });
                        });
                    }
                    if let Some(i) = remove {
                        s.lsp.servers.remove(i);
                    }
                    ui.horizontal(|ui| {
                        if ui.button("+ Add server").clicked() {
                            s.lsp.servers.push(phorge_config::LanguageServer::default());
                        }
                        for b in phorge_config::LanguageServer::builtin() {
                            if !s.lsp.servers.iter().any(|x| x.name == b.name)
                                && ui.button(format!("+ {}", b.name)).on_hover_text("Built in and on unless listed here: add it to change or turn it off").clicked()
                            {
                                s.lsp.servers.push(b);
                            }
                        }
                    });
                    ui.weak("TypeScript / JavaScript / React: npm install -g typescript typescript-language-server");
                });
                section(ui, "Plugins", |ui| {
                    ui.label("Themes, React and Next.js support, and more ship as plugins.");
                    if ui.button("Manage plugins…").clicked() {
                        action = SettingsAction::ManagePlugins;
                    }
                });
                section(ui, "Project", |ui| {
                    let mut ex = s.project.excluded_dirs.join(", ");
                    ui.label("Hidden directories (comma separated)");
                    if ui.text_edit_singleline(&mut ex).changed() {
                        s.project.excluded_dirs =
                            ex.split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect();
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Edit settings.toml (keymap & more)").clicked() {
                    action = SettingsAction::EditFile;
                }
                if ui.button("Open themes folder").clicked() {
                    action = SettingsAction::OpenThemesFolder;
                }
                if ui.button("Reset to defaults").clicked() {
                    *s = Settings::default();
                }
            });
        });
    if matches!(action, SettingsAction::None) && *s != before {
        SettingsAction::Changed
    } else {
        action
    }
}

fn section(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    egui::CollapsingHeader::new(title)
        .default_open(true)
        .show(ui, body);
}

fn side(ui: &mut Ui, label: &str, show: &mut bool, side: &mut PanelSide) {
    ui.horizontal(|ui| {
        ui.checkbox(show, label);
        ui.selectable_value(side, PanelSide::Left, "Left");
        ui.selectable_value(side, PanelSide::Right, "Right");
    });
}
