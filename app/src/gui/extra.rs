//! GUI: output formats and mode A/B, undo/redo of block edits, block review, versions,
//! preflight and concordance.

use super::*;

/// Output formats offered in the "Output" menu: (format, i18n key, extension).
pub(super) const OUTPUTS: &[(&str, &str, &str)] = &[
    ("pdf-a", "fmt_pdf_a", "pdf"),
    ("pdf-b", "fmt_pdf_b", "pdf"),
    ("docx", "fmt_docx", "docx"),
    ("docx-fixed", "fmt_docx_fixed", "docx"),
    ("pptx-fixed", "fmt_pptx_fixed", "pptx"),
    ("png", "fmt_png", "png"),
    ("jpg", "fmt_jpg", "jpg"),
    ("typ", "fmt_typ", "typ"),
    ("pdf-ocr", "fmt_pdf_ocr", "pdf"),
    ("pdf-x", "fmt_pdf_x", "pdf"),
    ("pdf-cmyk", "fmt_pdf_cmyk", "pdf"),
];

impl TdApp {
    /// Segmented A | B switch (mode A = rebuild with reflow, B = overlay).
    pub(super) fn mode_toggle(&mut self, ui: &mut egui::Ui) {
        let cur_a = self.settings.mode == "A";
        ui.label(RichText::new(self.tr("mode")).small().color(MUTED)).on_hover_text(self.tr("mode_hint"));
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut set = None;
        for (a, key) in [(true, "mode_a"), (false, "mode_b")] {
            let sel = cur_a == a;
            let txt = RichText::new(self.tr(key)).color(if sel { SHEET } else { INK2 });
            let b = egui::Button::new(txt)
                .fill(if sel { INK } else { SHEET })
                .stroke(Stroke::new(1.0, RULE_STRONG))
                .corner_radius(R0)
                .min_size(Vec2::new(26.0, 0.0));
            if ui.add(b).on_hover_text(self.tr("mode_hint")).clicked() {
                set = Some(a);
            }
        }
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some(a) = set {
            self.settings.mode = if a { "A" } else { "B" }.into();
            let _ = self.settings.save();
            if let Some(p) = self.project.as_mut() {
                p.doc.mode = if a { tdcat_ir::Mode::A } else { tdcat_ir::Mode::B };
            }
        }
    }

    pub(super) fn output_menu(&mut self, ui: &mut egui::Ui) {
        let kind = self.project.as_ref().map(|p| p.doc.kind);
        ui.menu_button(format!("{} ▾", self.tr("output")), |ui| {
            for (fmt, key, ext) in OUTPUTS {
                let pdf_only = matches!(*fmt, "pdf-b" | "docx-fixed" | "pptx-fixed" | "pdf-ocr");
                let enabled = !pdf_only || kind == Some(DocKind::Pdf);
                if ui.add_enabled(enabled, egui::Button::new(self.tr(key))).clicked() {
                    self.start_export(fmt, ext, false);
                    ui.close();
                }
            }
            ui.separator();
            // Rebuild the original text, no translation: clean reflowed PDF, scan → text, conversion.
            ui.menu_button(self.tr("no_translation"), |ui| {
                for (fmt, key, ext) in OUTPUTS.iter().filter(|o| !matches!(o.0, "pdf-ocr")) {
                    let pdf_only = matches!(*fmt, "pdf-b" | "docx-fixed" | "pptx-fixed");
                    let enabled = !pdf_only || kind == Some(DocKind::Pdf);
                    if ui.add_enabled(enabled, egui::Button::new(self.tr(key))).clicked() {
                        self.start_export(fmt, ext, true);
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(self.tr("no_translation_hint"));
        });
    }

    /// Produce one output format in the background (concept: three outputs from one IR).
    pub(super) fn start_export(&mut self, fmt: &str, ext: &str, source_only: bool) {
        self.commit_editor_into(None);
        let Some(p) = &self.project else { return };
        let stem = p.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let suffix = match fmt {
            "pdf-a" => ".reflow",
            "docx" => ".flow",
            "docx-fixed" | "pptx-fixed" => ".fixed",
            "pdf-ocr" => ".searchable",
            "pdf-x" => ".pdfx",
            "pdf-cmyk" => ".cmyk",
            _ => "",
        };
        let lang = if source_only { &p.doc.src_lang } else { &p.doc.tgt_lang };
        let def = format!("{stem}.{lang}{suffix}.{ext}");
        let Some(out) = rfd::FileDialog::new().set_file_name(def).save_file() else { return };
        let Some(p) = self.project.take() else { return };
        let (tx, settings, engine, fmt) = (self.tx.clone(), self.settings.clone(), self.engine.clone(), fmt.to_string());
        self.busy = Some(format!("{} {fmt}", self.tr("output")));
        std::thread::spawn(move || {
            let res = if source_only {
                core::export_source(&p, &fmt, &out, engine.as_deref(), &settings, 150.0)
            } else {
                core::export_as(&p, &fmt, &out, engine.as_deref(), &settings, 150.0)
            };
            let _ = match res {
                Ok(files) => {
                    let preview = if fmt.starts_with("pdf") { std::fs::read(&files[0]).ok() } else { None };
                    tx.send(Msg::Exported(Box::new(p), files, preview))
                }
                Err(e) => tx.send(Msg::Failed(Some(Box::new(p)), format!("{e:#}"))),
            };
        });
    }

    // ------------------------------------------------------------------ undo / redo

    pub(super) fn push_undo(&mut self) {
        if let Some(p) = &self.project {
            self.undo.push(p.doc.clone());
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    pub(super) fn undo(&mut self) {
        let Some(prev) = self.undo.pop() else { return };
        if let Some(p) = self.project.as_mut() {
            self.redo.push(std::mem::replace(&mut p.doc, prev));
            self.after_ir_change();
        }
    }

    pub(super) fn redo(&mut self) {
        let Some(next) = self.redo.pop() else { return };
        if let Some(p) = self.project.as_mut() {
            self.undo.push(std::mem::replace(&mut p.doc, next));
            self.after_ir_change();
        }
    }

    fn after_ir_change(&mut self) {
        self.rebuild_rows();
        self.editor_for = None;
        self.sync_editor();
    }

    /// Move (or resize) a PDF block by `dx, dy` points. Moving shifts its lines too, so the
    /// overlay keeps the baselines relative to the frame.
    pub(super) fn edit_block_geometry(&mut self, pi: usize, bi: usize, dx: f32, dy: f32, resize: bool) {
        let Some(b) = self.project.as_mut().and_then(|p| p.doc.parts.get_mut(pi)).and_then(|pt| pt.blocks.get_mut(bi)) else { return };
        let Some(bb) = b.bbox.as_mut() else { return };
        if resize {
            bb[2] = (bb[2] + dx).max(bb[0] + 8.0);
            bb[3] = (bb[3] + dy).max(bb[1] + 6.0);
        } else {
            bb[0] += dx;
            bb[2] += dx;
            bb[1] += dy;
            bb[3] += dy;
            for l in b.lines.iter_mut() {
                l.bbox[0] += dx;
                l.bbox[2] += dx;
                l.bbox[1] += dy;
                l.bbox[3] += dy;
                l.baseline += dy;
            }
        }
        b.why = Some(format!("{} · geometry set by user", b.why.clone().unwrap_or_default().split(" · geometry").next().unwrap_or("")));
    }

    // ------------------------------------------------------------------ windows

    /// Block review: every block with its decision, kind and the classifier's reasons.
    pub(super) fn blocks_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_blocks;
        let lang = self.lang;
        let mut change: Option<(usize, usize, Translate)> = None;
        let mut goto: Option<(usize, usize)> = None;
        if let Some(p) = &self.project {
            egui::Window::new(t(lang, "blocks").trim_end_matches('…')).open(&mut open).default_size([820.0, 520.0]).show(ctx, |ui| {
                ui.checkbox(&mut self.blocks_ask_only, t(lang, "ask_only"));
                ui.add_space(4.0);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    egui::Grid::new("blocks").striped(true).num_columns(5).min_col_width(40.0).show(ui, |ui| {
                        ui.label(RichText::new(t(lang, "decision")).strong());
                        ui.label(RichText::new("").strong());
                        ui.label(RichText::new(t(lang, "block")).strong());
                        ui.label(RichText::new(t(lang, "source")).strong());
                        ui.label(RichText::new(t(lang, "reason")).strong());
                        ui.end_row();
                        for (pi, part) in p.doc.parts.iter().enumerate() {
                            for (bi, b) in part.blocks.iter().enumerate() {
                                if self.blocks_ask_only && b.translate != Translate::Ask {
                                    continue;
                                }
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    for (tv, l) in [(Translate::Yes, "✓"), (Translate::Ask, "?"), (Translate::No, "—")] {
                                        let sel = b.translate == tv;
                                        let col = match tv {
                                            Translate::Yes => OK,
                                            Translate::Ask => WARN,
                                            Translate::No => MUTED,
                                        };
                                        let btn = egui::Button::new(RichText::new(l).color(if sel { SHEET } else { col }))
                                            .fill(if sel { col } else { SHEET })
                                            .stroke(Stroke::new(1.0, RULE))
                                            .corner_radius(R0)
                                            .min_size(Vec2::new(22.0, 18.0));
                                        if ui.add(btn).clicked() && !sel {
                                            change = Some((pi, bi, tv));
                                        }
                                    }
                                });
                                if ui.small_button("→").clicked() {
                                    goto = Some((pi, bi));
                                }
                                ui.label(RichText::new(format!("{} · {}", short_part(&part.name), kind_short(b.kind))).small().color(INK2));
                                ui.label(one_line(&tdcat_segment::plain_text(&b.source())).chars().take(70).collect::<String>());
                                ui.label(RichText::new(b.why.clone().unwrap_or_default()).small().color(MUTED));
                                ui.end_row();
                            }
                        }
                    });
                });
            });
        }
        if let Some((pi, bi, tv)) = change {
            self.set_block_translate(pi, bi, tv);
        }
        if let Some((pi, bi)) = goto {
            if self.project.as_ref().map_or(false, |p| p.doc.parts[pi].kind == PartKind::Page) {
                self.page = self.project.as_ref().unwrap().doc.parts[..pi].iter().filter(|x| x.kind == PartKind::Page).count();
            }
            self.select_block(pi, bi);
        }
        self.show_blocks = open;
    }

    /// Versions: content-addressed commits with Merkle roots, diff size, roll back.
    pub(super) fn versions_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_versions;
        let lang = self.lang;
        let (Some(store), Some(p)) = (&self.store, &self.project) else {
            self.show_versions = false;
            return;
        };
        let mut rollback: Option<tdcat_ir::Document> = None;
        egui::Window::new(t(lang, "versions").trim_end_matches('…')).open(&mut open).default_size([760.0, 420.0]).show(ctx, |ui| {
            let log = store.log(&p.doc.sha256).unwrap_or_default();
            let branches = store.branches(&p.doc.sha256).unwrap_or_default();
            let cur_root = tdcat_ir::merkle_root(&p.doc);
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new("versions").striped(true).num_columns(5).show(ui, |ui| {
                    for c in log.iter().rev() {
                        let Ok(doc) = store.load_commit(&c.id) else { continue };
                        let root = tdcat_ir::merkle_root(&doc);
                        let changes = tdcat_ir::diff(&doc, &p.doc).len();
                        let st = doc.stats();
                        let tags: Vec<&str> = branches.iter().filter(|(_, h)| *h == c.id).map(|(n, _)| n.as_str()).collect();
                        let head = root == cur_root;
                        ui.label(RichText::new(&c.id[..10]).monospace().color(if head { INK } else { INK2 }));
                        ui.label(RichText::new(&c.created_at).small());
                        ui.label(format!("{}/{} · {}", st.translated, st.translatable, c.message));
                        ui.label(
                            RichText::new(format!(
                                "merkle {} · Δ {changes}{}",
                                &root[..8],
                                if tags.is_empty() { String::new() } else { format!(" [{}]", tags.join(", ")) }
                            ))
                            .small()
                            .color(MUTED),
                        );
                        if ui.add_enabled(!head, egui::Button::new(t(lang, "rollback"))).clicked() {
                            rollback = Some(doc);
                        }
                        ui.end_row();
                    }
                });
            });
        });
        if let Some(doc) = rollback {
            self.push_undo();
            if let Some(p) = self.project.as_mut() {
                p.doc = doc;
            }
            self.after_ir_change();
            self.logln(t(lang, "rollback"));
        }
        self.show_versions = open;
    }

    /// Preflight of the last built PDF: fonts, images, colour, boxes; bleed.
    pub(super) fn preflight_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_preflight;
        let lang = self.lang;
        let mut bleed = false;
        egui::Window::new(t(lang, "preflight").trim_end_matches('…')).open(&mut open).default_size([560.0, 420.0]).show(ctx, |ui| {
            let Some(out) = self.last_output.clone().filter(|o| o.extension().map_or(false, |e| e.eq_ignore_ascii_case("pdf"))) else {
                ui.label(t(lang, "no_output"));
                return;
            };
            if self.preflight.as_ref().map(|(p, _)| p != &out).unwrap_or(true) {
                let r = match (&self.engine, std::fs::read(&out)) {
                    (Some(e), Ok(b)) => core::pdf::prepress::preflight(e, &b).map_err(|e| e.to_string()),
                    (None, _) => Err("PDFium".into()),
                    (_, Err(e)) => Err(e.to_string()),
                };
                self.preflight = Some((out.clone(), r));
            }
            ui.label(RichText::new(out.display().to_string()).small().color(INK2));
            ui.separator();
            match &self.preflight.as_ref().unwrap().1 {
                Err(e) => {
                    ui.colored_label(BAD, e);
                }
                Ok(r) => {
                    egui::Grid::new("pf").num_columns(2).show(ui, |ui| {
                        let row = |ui: &mut egui::Ui, k: &str, v: String| {
                            ui.label(RichText::new(k).color(INK2));
                            ui.label(v);
                            ui.end_row();
                        };
                        row(ui, "pages", format!("{} · {:?} mm", r.pages, r.page_sizes_mm));
                        row(ui, "fonts embedded", r.fonts_embedded.join(", "));
                        row(ui, "not embedded", r.fonts_not_embedded.join(", "));
                        row(ui, "images < 150 dpi", r.low_res_images.len().to_string());
                        row(ui, "colour spaces", r.colour_spaces.join(", "));
                        row(ui, "TrimBox / BleedBox", format!("{} / {}", r.has_trim_box, r.has_bleed_box));
                        row(ui, "OutputIntent", r.output_intent.to_string());
                    });
                    ui.separator();
                    for i in &r.issues {
                        ui.colored_label(WARN, format!("• {i}"));
                    }
                    if r.issues.is_empty() {
                        ui.colored_label(OK, "OK");
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        bleed = ui.button(t(lang, "bleed")).clicked();
                        let gs = core::pdf::prepress::ghostscript();
                        ui.label(
                            RichText::new(format!("Ghostscript: {}", gs.map(|p| p.display().to_string()).unwrap_or_else(|| "—".into()))).small().color(MUTED),
                        );
                    });
                }
            }
        });
        if bleed {
            if let Some(out) = self.last_output.clone() {
                let dst = out.with_extension("bleed.pdf");
                let r = std::fs::read(&out)
                    .map_err(anyhow::Error::from)
                    .and_then(|b| core::pdf::prepress::add_bleed(&b, 3.0))
                    .and_then(|b| Ok(std::fs::write(&dst, b)?));
                self.logln(match r {
                    Ok(_) => format!("bleed → {}", dst.display()),
                    Err(e) => format!("{}: {e:#}", t(lang, "error")),
                });
            }
        }
        self.show_preflight = open;
    }

    /// Concordance search in the TM (right panel, TM tab).
    pub(super) fn concordance_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        section(ui, self.tr("concordance"));
        let r = ui.add(egui::TextEdit::singleline(&mut self.concordance_q).desired_width(f32::INFINITY).hint_text("…"));
        if r.changed() {
            self.concordance = match (&self.store, &self.project) {
                (Some(st), Some(p)) => st.concordance(&self.concordance_q, &p.doc.src_lang, &p.doc.tgt_lang, 30).unwrap_or_default(),
                _ => vec![],
            };
        }
        for (s, tg, _) in &self.concordance {
            ui.label(RichText::new(tdcat_segment::plain_text(s)).small().color(INK2));
            ui.label(RichText::new(tdcat_segment::plain_text(tg)).small());
            rule(ui, RULE_LIGHT);
        }
    }
}
