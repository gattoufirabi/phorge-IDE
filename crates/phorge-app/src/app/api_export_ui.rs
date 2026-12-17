//! "Export ▾" in the Framework panel's route views: Postman, OpenAPI
//! (YAML / JSON) and `.http` files from Laravel, Symfony or Next.js routes.

use egui::Ui;

use super::PhorgeApp;
use crate::api_export::{self, ApiRoute};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportFormat {
    Postman,
    OpenApiYaml,
    OpenApiJson,
    Http,
}

impl ExportFormat {
    const ALL: [ExportFormat; 4] = [
        Self::Postman,
        Self::OpenApiYaml,
        Self::OpenApiJson,
        Self::Http,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Postman => "Postman collection…",
            Self::OpenApiYaml => "OpenAPI 3 (YAML)…",
            Self::OpenApiJson => "OpenAPI 3 (JSON)…",
            Self::Http => "HTTP requests file (.http)…",
        }
    }

    fn file_name(self, project: &str) -> String {
        match self {
            Self::Postman => format!("{project}.postman_collection.json"),
            Self::OpenApiYaml => "openapi.yaml".into(),
            Self::OpenApiJson => "openapi.json".into(),
            Self::Http => "api.http".into(),
        }
    }
}

/// The Export menu; `all_routes` toggles "only /api routes".
pub(super) fn export_menu(ui: &mut Ui, all_routes: &mut bool, pick: &mut Option<ExportFormat>) {
    ui.menu_button("Export ▾", |ui| {
        for f in ExportFormat::ALL {
            if ui.button(f.label()).clicked() {
                *pick = Some(f);
                ui.close();
            }
        }
        ui.separator();
        ui.checkbox(all_routes, "Include web routes (not only /api)");
    })
    .response
    .on_hover_text("Export the routes as a Postman collection, OpenAPI document or .http file");
}

impl PhorgeApp {
    /// The routes of the current route view, framework-neutral.
    fn api_routes(&self, next: bool, all: bool) -> Result<Vec<ApiRoute>, String> {
        let root = self
            .project
            .as_ref()
            .map(|p| p.root.clone())
            .ok_or("No project open")?;
        if next {
            let routes = self
                .framework
                .next_routes
                .clone()
                .unwrap_or_else(|| crate::js::next_routes(&root));
            return Ok(api_export::from_next(&routes, &root));
        }
        // Routes view not opened yet: Laravel routes can be read statically.
        let scanned;
        let routes = match self.framework.routes() {
            Some(Ok(routes)) => routes,
            Some(Err(e)) => return Err(e.clone()),
            None if self.framework.kind == Some(crate::framework::Framework::Laravel) => {
                scanned = crate::framework::scan_laravel_routes(&root);
                &scanned
            }
            None => return Err("open Framework > Routes first, so the routes are loaded".into()),
        };
        let api = api_export::from_framework(routes, !all);
        // A project with no /api prefix: export everything.
        Ok(if api.is_empty() && !all {
            api_export::from_framework(routes, false)
        } else {
            api
        })
    }

    /// The palette's export commands: from whichever routes this project has.
    pub(super) fn export_api_command(&mut self, fmt: ExportFormat) {
        let next =
            self.framework.kind.is_none() && self.framework.js == Some(crate::js::JsKind::Next);
        if self.framework.kind.is_none() && !next {
            return self.notify("API export needs a Laravel, Symfony or Next.js project".into());
        }
        let all = self.framework.export_all;
        self.export_api(fmt, next, all);
    }

    pub(super) fn export_api(&mut self, fmt: ExportFormat, next: bool, all: bool) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        let routes = match self.api_routes(next, all) {
            Ok(r) if r.is_empty() => return self.notify("No API routes to export".into()),
            Ok(r) => r,
            Err(e) => return self.notify(format!("Export failed: {e}")),
        };
        let name = root
            .file_name()
            .map_or_else(|| "api".to_owned(), |n| n.to_string_lossy().into_owned());
        let base = api_export::base_url(&root, next);
        let text = match fmt {
            ExportFormat::Postman => pretty(&api_export::postman(&name, &base, &routes)),
            ExportFormat::OpenApiJson => pretty(&api_export::openapi(&name, &base, &routes)),
            ExportFormat::OpenApiYaml => {
                api_export::to_yaml(&api_export::openapi(&name, &base, &routes))
            }
            ExportFormat::Http => api_export::http_file(&base, &routes),
        };
        let Some(path) = super::FileDialog::new()
            .set_title(fmt.label().trim_end_matches('…'))
            .set_directory(&root)
            .set_file_name(fmt.file_name(&name))
            .save_file()
        else {
            return;
        };
        match std::fs::write(&path, text) {
            Ok(()) => {
                self.notify(format!(
                    "Exported {} endpoints to {}",
                    routes.len(),
                    path.display()
                ));
                self.open_file(&path);
            }
            Err(e) => self.notify(format!("Export failed: {e}")),
        }
    }
}

fn pretty(v: &serde_json::Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default() + "\n"
}
