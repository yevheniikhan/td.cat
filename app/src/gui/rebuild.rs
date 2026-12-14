//! Main screen: rebuild → check → (optionally) translate and rebuild again.
//! Original page on the left, rebuilt page on the right, the verification verdict below.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Workspace {
    /// Rebuild and verify (main workflow)
    Rebuild,
    /// Segment-level translation editing (CAT)
    Segments,
}

/// Last verified rebuild shown on the main screen.
pub(super) struct Shown {
    pub checked: core::Checked,
    pub translated: bool,
    pub version: u64,
}

impl TdApp {
    pub(super) fn workspace_tabs(&mut self, ui: &mut egui::Ui) {
        for (w, key) in [(Workspace::Rebuild, "ws_rebuild"), (Workspace::Segments, "ws_segments")] {
            if tab(ui, self.workspace == w, self.tr(key)) {
                self.workspace = w;
            }
        }
    }

    /// Command bar of the main screen.
    pub(super) fn rebuild_bar(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy.is_some();
        let has = self.project.is_some();
        if ui.add_enabled(!busy, egui::Button::new(self.tr("open"))).clicked() {
            self.open_dialog();
        }
        ui.separator();
        if ui.add_enabled(has && !busy && self.engine.is_some(), primary(self.tr("rebuild"))).on_hover_text(self.tr("rebuild_hint")).clicked() {
            self.start_rebuild(false);
        }
        ui.separator();
        let mut kind = self.settings.provider.kind.clone();
        egui::ComboBox::from_id_salt("prov2").selected_text(provider_label(&kind)).width(160.0).show_ui(ui, |ui| {
            for k in ProviderConfig::kinds() {
                ui.selectable_value(&mut kind, k.to_string(), provider_label(k));
            }
        });
        if kind != self.settings.provider.kind {
            self.settings.provider.kind = kind;
            self.settings.provider.model.clear();
            self.models.clear();
            let _ = self.settings.save();
        }
        if ui
            .add_enabled(has && !busy && self.engine.is_some(), egui::Button::new(self.tr("translate_rebuild")))
            .on_hover_text(self.tr("translate_rebuild_hint"))
            .clicked()
        {
            self.start_translate_rebuild();
        }
        ui.separator();
        ui.add_enabled_ui(has && !busy, |ui| self.output_menu(ui));
    }

    /// Rebuild (original text or translation) and verify, in the background.
    pub(super) fn start_rebuild(&mut self, translated: bool) {
        self.commit_editor_into(None);
        let Some(engine) = self.engine.clone() else { return };
        let Some(p) = self.project.take() else { return };
        let (tx, settings) = (self.tx.clone(), self.settings.clone());
        self.busy = Some(self.tr(if translated { "rebuilding_tr" } else { "rebuilding" }).to_string());
        std::thread::spawn(move || {
            let res = core::rebuild_checked(&p, &engine, &settings, translated);
            let _ = match res {
                Ok(c) => tx.send(Msg::Checked(Box::new(p), Box::new(c), translated)),
                Err(e) => tx.send(Msg::Failed(Some(Box::new(p)), format!("{e:#}"))),
            };
        });
    }

    /// Translate the untranslated segments, then rebuild the translation and verify it.
    pub(super) fn start_translate_rebuild(&mut self) {
        self.commit_editor_into(None);
        let Some(engine) = self.engine.clone() else { return };
        let Some(p) = self.project.take() else { return };
        let (tx, settings, terms) = (self.tx.clone(), self.settings.clone(), self.glossary_cache.clone());
        self.busy = Some(format!("{} · {}", self.tr("translate"), settings.provider.kind));
        std::thread::spawn(move || {
            let mut p = p;
            let res = translate_job(&mut p, &settings, terms, vec![], &tx).and_then(|msg| {
                let _ = tx.send(Msg::Log(msg));
                core::rebuild_checked(&p, &engine, &settings, true)
            });
            let _ = match res {
                Ok(c) => tx.send(Msg::Checked(Box::new(p), Box::new(c), true)),
                Err(e) => tx.send(Msg::Failed(Some(Box::new(p)), format!("{e:#}"))),
            };
        });
    }

    fn page_texture(&mut self, ctx: &egui::Context, right: bool, bytes: &[u8], page: usize, version: u64) -> Option<(egui::TextureHandle, [usize; 2])> {
        let key = (page, version, right);
        let slot = if right { &self.rb_right } else { &self.rb_left };
        if let Some((k, tex, size)) = slot {
            if *k == key {
                return Some((tex.clone(), *size));
            }
        }
        let engine = self.engine.clone()?;
        let img = engine.render_page(bytes, page, 1000).ok()?;
        let size = [img.width() as usize, img.height() as usize];
        let ci = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
        let tex = ctx.load_texture(format!("rb{}-{page}", right as u8), ci, egui::TextureOptions::LINEAR);
        let v = Some((key, tex.clone(), size));
        if right {
            self.rb_right = v;
        } else {
            self.rb_left = v;
        }
        Some((tex, size))
    }

    /// Central area of the main screen.
    pub(super) fn rebuild_view(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let Some(p) = &self.project else { return };
        let is_pdf = p.doc.kind == DocKind::Pdf;
        let original = if is_pdf { Some(p.original.clone()) } else { None };
        let src_pages = p.doc.parts.iter().filter(|x| x.kind == PartKind::Page).count();
        let out_pages = self.shown.as_ref().map(|s| s.checked.check.pages_output).unwrap_or(0);
        let n = src_pages.max(out_pages).max(1);
        if self.rb_page >= n {
            self.rb_page = n - 1;
        }
        // verdict panel
        egui::Panel::bottom("verdict").resizable(true).default_size(190.0).show(ui, |ui| self.verdict(ui));
        // header: pager, zoom
        ui.horizontal(|ui| {
            ui.label(RichText::new(t(lang, "original")).strong().color(INK));
            ui.add_space(ui.available_width() / 2.0 - 120.0);
            ui.label(
                RichText::new(match &self.shown {
                    Some(s) if s.translated => t(lang, "rebuilt_tr"),
                    Some(_) => t(lang, "rebuilt_src"),
                    None => t(lang, "rebuilt_none"),
                })
                .strong()
                .color(INK),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("›").clicked() && self.rb_page + 1 < n {
                    self.rb_page += 1;
                }
                ui.label(RichText::new(format!("{} / {n}", self.rb_page + 1)).monospace());
                if ui.small_button("‹").clicked() && self.rb_page > 0 {
                    self.rb_page -= 1;
                }
                ui.separator();
                ui.add(egui::Slider::new(&mut self.zoom, 0.5..=3.0).show_value(false)).on_hover_text(t(lang, "zoom"));
            });
        });
        rule(ui, RULE);
        let ctx = ui.ctx().clone();
        let page = self.rb_page;
        let left = original.as_ref().and_then(|b| if page < src_pages { self.page_texture(&ctx, false, b, page, 0) } else { None });
        let right = match &self.shown {
            Some(s) if page < s.checked.check.pages_output => {
                let (bytes, v) = (s.checked.pdf.clone(), s.version);
                self.page_texture(&ctx, true, &bytes, page, v)
            }
            _ => None,
        };
        let zoom = self.zoom;
        egui::ScrollArea::both().id_salt("rbview").show(ui, |ui| {
            let half = ((ui.available_width() - 16.0) / 2.0).max(150.0) * zoom;
            ui.horizontal_top(|ui| {
                for (side, tex) in [(0, &left), (1, &right)] {
                    ui.vertical(|ui| {
                        ui.set_width(half);
                        match tex {
                            Some((tx, size)) => {
                                let h = half * size[1] as f32 / size[0] as f32;
                                let (r, _) = ui.allocate_exact_size(Vec2::new(half, h), Sense::hover());
                                ui.painter().rect_filled(r, R0, SHEET);
                                ui.painter().image(tx.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                                ui.painter().rect_stroke(r, R0, Stroke::new(1.0, RULE_STRONG), StrokeKind::Outside);
                            }
                            None => {
                                let msg = if side == 0 && !is_pdf {
                                    t(lang, "no_original_preview")
                                } else if side == 1 && self.shown.is_none() {
                                    t(lang, "press_rebuild")
                                } else {
                                    ""
                                };
                                let (r, _) = ui.allocate_exact_size(Vec2::new(half, half * 1.414), Sense::hover());
                                ui.painter().rect_filled(r, R0, FAINT);
                                ui.painter().rect_stroke(r, R0, Stroke::new(1.0, RULE), StrokeKind::Inside);
                                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(13.0), MUTED);
                            }
                        }
                    });
                }
            });
        });
    }

    /// Verdict of the last rebuild: status, numbers, problems, files.
    fn verdict(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let Some(s) = &self.shown else {
            ui.add_space(8.0);
            ui.label(RichText::new(t(lang, "verdict_none")).color(MUTED));
            return;
        };
        let c = &s.checked.check;
        let mut save_pdf = false;
        let mut save_report = false;
        let mut open_report = false;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (col, label) = if c.status == "PASS" { (OK, t(lang, "check_pass")) } else { (BAD, t(lang, "check_fail")) };
            ui.label(RichText::new(format!(" {label} ")).strong().color(SHEET).background_color(col));
            ui.label(RichText::new(format!("SHA-256 {}", &c.sha256[..16])).monospace().small().color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                save_report = ui.button(t(lang, "save_report")).clicked();
                open_report = ui.button(t(lang, "open_report")).clicked();
                save_pdf = ui.add(primary(t(lang, "save_pdf"))).clicked();
            });
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt("verdict").show(ui, |ui| {
            egui::Grid::new("metrics").num_columns(4).spacing([18.0, 3.0]).show(ui, |ui| {
                let m = |ui: &mut egui::Ui, k: &str, v: String, ok: bool| {
                    ui.label(RichText::new(k).color(INK2));
                    ui.label(RichText::new(v).monospace().color(if ok { INK } else { BAD }));
                };
                m(ui, t(lang, "m_text"), format!("{:.2} %", c.coverage * 100.0), c.coverage >= 0.995);
                m(ui, t(lang, "m_order"), format!("{:.2} %", c.order * 100.0), c.order >= 0.98);
                ui.end_row();
                m(ui, t(lang, "m_pages"), format!("{} → {}", c.pages_source, c.pages_output), true);
                m(ui, t(lang, "m_figures"), format!("{} → {}", c.figures_model, c.figures_output), c.figures_output >= c.figures_model);
                ui.end_row();
                m(ui, t(lang, "m_sizes"), c.type_sizes.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" · "), c.type_sizes.len() <= 6);
                m(ui, t(lang, "m_repro"), if c.reproducible { t(lang, "yes").to_string() } else { t(lang, "no").to_string() }, c.reproducible);
                ui.end_row();
                m(ui, t(lang, "m_fonts"), c.fonts.join(", "), true);
                m(ui, t(lang, "m_items"), c.expected_items.to_string(), true);
                ui.end_row();
            });
            if !c.issues.is_empty() {
                ui.add_space(4.0);
                for i in &c.issues {
                    ui.label(RichText::new(format!("• {i}")).color(BAD));
                }
                for x in c.missing.iter().take(20) {
                    ui.label(RichText::new(format!("  {} · {}", x.kind, x.text)).small().color(INK2));
                }
            }
        });
        if save_pdf || open_report || save_report {
            let (pdf, html, translated) = (s.checked.pdf.clone(), s.checked.report_html.clone(), s.translated);
            let stem = self.project.as_ref().and_then(|p| p.path.file_stem()).map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
            let suffix = if translated { self.project.as_ref().map(|p| p.doc.tgt_lang.clone()).unwrap_or_default() } else { "rebuilt".into() };
            if save_pdf {
                if let Some(path) = rfd::FileDialog::new().set_file_name(format!("{stem}.{suffix}.pdf")).save_file() {
                    let r = std::fs::write(&path, &pdf);
                    self.last_output = Some(path.clone());
                    self.logln(match r {
                        Ok(_) => format!("{}: {}", t(lang, "built"), path.display()),
                        Err(e) => format!("{}: {e}", t(lang, "error")),
                    });
                }
            }
            if save_report {
                if let Some(path) = rfd::FileDialog::new().set_file_name(format!("{stem}.{suffix}.check.html")).save_file() {
                    let _ = std::fs::write(&path, &html);
                }
            }
            if open_report {
                let path = std::env::temp_dir().join(format!("{stem}.{suffix}.check.html"));
                if std::fs::write(&path, &html).is_ok() {
                    open_in_system(&path);
                }
            }
        }
    }
}

/// Open a file with the system's default application.
pub(super) fn open_in_system(path: &std::path::Path) {
    #[cfg(windows)]
    let _ = std::process::Command::new("cmd").args(["/C", "start", ""]).arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

/// Translation of a project in a worker thread (shared by the main screen and the segment view).
pub(super) fn translate_job(
    p: &mut Project,
    settings: &core::Settings,
    terms: Vec<(String, String)>,
    only_ids: Vec<String>,
    tx: &std::sync::mpsc::Sender<Msg>,
) -> anyhow::Result<String> {
    let store = Store::open(&Store::default_path())?;
    let prov = tdcat_providers::build(&settings.provider)?;
    let txp = tx.clone();
    let mut cb = move |d: usize, n: usize| {
        let _ = txp.send(Msg::Progress(d, n));
    };
    let mut opts = TranslateOptions {
        glossary: terms,
        do_not_translate: core::dnt_terms(&store, settings),
        protect_numbers: settings.protect_numbers,
        only_empty: only_ids.is_empty(),
        only_ids,
        progress: Some(&mut cb),
        chunk: settings.provider.batch.max(1),
    };
    let st = core::translate(p, prov.as_ref(), &mut opts)?;
    p.commit(&store, &format!("translate with {}", prov.name()))?;
    store.log_event("user:gui", "document", &p.doc.sha256, "translate", &serde_json::json!({"provider": prov.name(), "sent": st.sent, "ok": st.ok}))?;
    Ok(format!("{}: {} sent · {} ok · {} repaired · {} tag issues", prov.name(), st.sent, st.ok, st.repaired, st.tag_problems))
}
