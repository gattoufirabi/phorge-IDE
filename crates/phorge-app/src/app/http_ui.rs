//! `.http` files: a "Send request" bar and the response next to the editor.

use egui::{Color32, FontId, RichText, Ui};

use super::PhorgeApp;
use crate::http_client::{HttpRequest, HttpResponse};
use crate::tasks::TaskEvent;
use crate::theme::c32;

#[derive(Default)]
pub(super) struct HttpState {
    pub(super) running: Option<String>,
    /// The last request sent and its answer.
    pub(super) last: Option<(HttpRequest, Result<HttpResponse, String>)>,
}

pub(crate) fn is_http_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".http") || n.ends_with(".rest")
}

fn status_color(status: u16) -> Color32 {
    match status {
        200..=299 => Color32::from_rgb(0x4c, 0xaf, 0x50),
        300..=399 => Color32::from_rgb(0x21, 0x96, 0xf3),
        400..=499 => Color32::from_rgb(0xff, 0x98, 0x00),
        _ => Color32::from_rgb(0xf4, 0x43, 0x36),
    }
}

/// The body pretty-printed when it is JSON, and the language to colour it.
fn pretty_body(r: &HttpResponse) -> (String, &'static str) {
    let ct = r.header("content-type").unwrap_or("").to_ascii_lowercase();
    let trimmed = r.body.trim_start();
    if (ct.contains("json") || trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&r.body)
        && let Ok(p) = serde_json::to_string_pretty(&v)
    {
        return (p, "json");
    }
    let lang = if ct.contains("html") {
        "html"
    } else if ct.contains("xml") {
        "xml"
    } else {
        ""
    };
    (r.body.clone(), lang)
}

/// The bar above a `.http` file; true when "Send request" is clicked.
pub(super) fn http_bar(state: &mut HttpState, ui: &mut Ui) -> bool {
    let mut send = false;
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.weak("HTTP requests");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            if state.last.is_some() && ui.small_button("Clear").clicked() {
                state.last = None;
            }
            if let Some(name) = &state.running {
                ui.spinner();
                ui.weak(name);
            } else if ui
                .button("▶ Send request")
                .on_hover_text("Sends the request under the caret (Http: Send Request)")
                .clicked()
            {
                send = true;
            }
        });
    });
    send
}

impl PhorgeApp {
    /// Sends the request under the caret of the active `.http` file.
    pub(super) fn send_http_request(&mut self) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let Some((vars, req)) = crate::http_client::request_at(&od.doc.text, od.cursor_byte())
        else {
            return self.notify("No request in this file: write `GET https://…`".into());
        };
        self.http.running = Some(req.name.clone());
        let tx = self.tasks_tx.clone();
        std::thread::spawn(move || {
            let result = crate::http_client::send(&req, &vars);
            let _ = tx.send(TaskEvent::Http(Box::new((req, result))));
        });
    }

    pub(super) fn on_http(&mut self, done: (HttpRequest, Result<HttpResponse, String>)) {
        self.http.running = None;
        self.http.last = Some(done);
    }

    /// The answer of the last request.
    pub(super) fn http_response_view(&self, ui: &mut Ui) {
        let Some((req, result)) = &self.http.last else {
            return;
        };
        egui::ScrollArea::both()
            .id_salt("http-response")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new().inner_margin(12.0).show(ui, |ui| {
                    ui.label(RichText::new(&req.name).strong());
                    ui.add_space(4.0);
                    match result {
                        Err(e) => {
                            ui.colored_label(ui.visuals().error_fg_color, e);
                        }
                        Ok(r) => {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(r.status_line.trim_start_matches("HTTP/1.1 "))
                                        .strong()
                                        .color(status_color(r.status)),
                                );
                                ui.weak(format!("{} ms · {} bytes", r.millis, r.body.len()));
                            });
                            egui::CollapsingHeader::new(format!("Headers ({})", r.headers.len()))
                                .id_salt("http-headers")
                                .show(ui, |ui| {
                                    egui::Grid::new("http-headers-grid").striped(true).show(
                                        ui,
                                        |ui| {
                                            for (k, v) in &r.headers {
                                                ui.monospace(k);
                                                ui.monospace(v);
                                                ui.end_row();
                                            }
                                        },
                                    );
                                });
                            ui.add_space(6.0);
                            let (body, lang) = pretty_body(r);
                            if body.is_empty() {
                                ui.weak("(empty body)");
                            } else {
                                let job = crate::markdown_view::code_job(
                                    lang,
                                    &body,
                                    &self.theme,
                                    FontId::monospace(13.0),
                                );
                                egui::Frame::new()
                                    .fill(c32(self.theme.ui.panel))
                                    .corner_radius(4.0)
                                    .inner_margin(8.0)
                                    .show(ui, |ui| {
                                        ui.add(egui::Label::new(job).extend().selectable(true));
                                    });
                            }
                        }
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_bodies_are_pretty() {
        let r = HttpResponse {
            status: 200,
            status_line: "HTTP/1.1 200 OK".into(),
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: "{\"a\":[1,2]}".into(),
            millis: 1,
        };
        let (body, lang) = pretty_body(&r);
        assert_eq!(lang, "json");
        assert!(body.contains("\n  \"a\": ["));
        assert!(is_http_file("api.http") && is_http_file("x.REST") && !is_http_file("a.md"));
    }
}
