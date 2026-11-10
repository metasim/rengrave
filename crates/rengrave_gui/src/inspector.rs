// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2011-2026 Scorch
// SPDX-FileCopyrightText: 2026 Simeon H.K. Fitch
//
// Ported from labels and tooltip text of F-Engrave 1.78. The layout is new.

//! The settings panel: all job settings, grouped by the step of the workflow they belong to.

use crate::app::{RengraveApp, Tab};
use crate::icons;
use crate::widgets::{Form, Number, UiExt};
use egui::{CollapsingHeader, Grid, Ui};
use rengrave_core::unicode_blocks::UnicodeBlock;
use rengrave_core::{
    ArcFit, BitShape, CheckScope, CleanupBit, CutType, FontRef, HeightCalc, InputType, Justify,
    Origin, Settings, SurfacePattern, Tracer, TurnPolicy,
};

const PERCENT: &str = " %";
const DEGREES: &str = "°";

impl RengraveApp {
    /// Draws the panel: tabs, the active tab's settings, and the primary action.
    pub(crate) fn inspector(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.tab_bar(
            &mut self.tab,
            &[
                (Tab::Design, "Design", "What to cut, and where"),
                (Tab::Toolpath, "Toolpath", "How to cut it"),
                (Tab::Output, "Output", "G-code format and exports"),
            ],
        );
        ui.add_space(6.0);

        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| match self.tab {
                Tab::Design => self.design_tab(ui),
                Tab::Toolpath => self.toolpath_tab(ui),
                Tab::Output => self.output_tab(ui),
            });
    }

    /// The V-carve recalculation controls, which sit in the toolbar beside the view tabs.
    pub(crate) fn carve_controls(&mut self, ui: &mut Ui) {
        if !self.settings.is_v_carve() {
            return;
        }
        // Compact, so that the controls fit inside the height of the tabs.
        ui.compact(|ui| {
            // Laid out right to left, so the last control added is the leftmost.
            // With Auto on, paths are always current, so there is nothing to refresh.
            let can_refresh = self.issues.is_empty() && !self.live_carve;
            if ui
                .icon_button(can_refresh, icons::CALCULATE, "Refresh")
                .on_hover_text("Reload the source file and calculate V-carve paths now (F5)")
                .on_disabled_hover_text("Paths update automatically while Auto is on")
                .clicked()
            {
                self.reload_and_recalculate();
            }
            let auto = ui.checkbox(&mut self.live_carve, "Auto").on_hover_text(
                "Recalculate V-carve paths after every change. Turn off for very large designs.",
            );
            if auto.changed() && self.live_carve && self.carve_is_stale() && self.issues.is_empty()
            {
                self.recalculate(true);
            }
        });
    }

    fn design_tab(&mut self, ui: &mut Ui) {
        CollapsingHeader::new(ui.section_heading("Source"))
            .default_open(true)
            .show(ui, |ui| {
                ui.segmented(
                    &mut self.settings.input_type,
                    &[
                        (InputType::Text, "Text", "Engrave text in a font"),
                        (
                            InputType::FontPage,
                            "Font Page",
                            "Engrave a page of the characters in a font",
                        ),
                        (InputType::Image, "Image", "Engrave a DXF drawing or bitmap"),
                        (
                            InputType::Surface,
                            "Surface",
                            "Face a rectangle of stock flat",
                        ),
                    ],
                );
                ui.add_space(4.0);
                if self.settings.input_type.uses_font() {
                    self.font_row(ui);
                }
                match self.settings.input_type {
                    InputType::Text => self.text_source(ui),
                    InputType::FontPage => self.font_page_source(ui),
                    InputType::Image => self.image_source(ui),
                    InputType::Surface => self.surface_source(ui),
                }
            });
        if self.settings.input_type.is_surface() {
            CollapsingHeader::new(ui.section_heading("Position"))
                .default_open(true)
                .show(ui, |ui| self.position_section(ui));
            return;
        }
        CollapsingHeader::new(ui.section_heading("Size and spacing"))
            .default_open(true)
            .show(ui, |ui| self.size_section(ui));
        if self.settings.input_type.uses_font() {
            CollapsingHeader::new(ui.section_heading("Advanced spacing"))
                .default_open(false)
                .show(ui, |ui| self.spacing_section(ui));
        }
        CollapsingHeader::new(ui.section_heading("Position"))
            .default_open(true)
            .show(ui, |ui| self.position_section(ui));
    }

    /// The size of the area to surface.
    fn surface_source(&mut self, ui: &mut Ui) {
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        ui.form_grid("surface_area_grid", |ui| {
            form.length(
                ui,
                "Width",
                "surface_width",
                "Size of the area along X",
                &mut s.surface_width,
            );
            form.length(
                ui,
                "Height",
                "surface_height",
                "Size of the area along Y",
                &mut s.surface_height,
            );
        });
    }

    fn text_source(&mut self, ui: &mut Ui) {
        let label = ui.label(ui.control_label("Text to engrave"));
        ui.add(
            egui::TextEdit::multiline(&mut self.settings.text)
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label.id);
    }

    /// The font picker, shared by the modes that engrave characters.
    fn font_row(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let selected = self.font_label();
            let label = ui.label(ui.control_label("Font"));
            // A click in the filter must not close the menu; choosing a font does.
            let just_opened = !self.font_menu_open;
            let response = egui::ComboBox::from_id_salt("font_combo")
                .selected_text(selected)
                .width(170.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| self.font_menu(ui, just_opened));
            self.font_menu_open = response.inner.is_some();
            response
                .response
                .labelled_by(label.id)
                .on_hover_text("The font to engrave");
        });
    }

    /// The block chooser and pager of the font page.
    fn font_page_source(&mut self, ui: &mut Ui) {
        let coverage = self.font_coverage.clone();
        let latin = "Basic Latin and Latin-1";
        let selected = match UnicodeBlock::named(&self.settings.font_block) {
            Some(block) => block.name,
            None => latin,
        };
        ui.horizontal(|ui| {
            let label = ui.label(ui.control_label("Characters"));
            let response = egui::ComboBox::from_id_salt("font_block_combo")
                .selected_text(selected)
                .width(170.0)
                .show_ui(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            let mut chosen = self.settings.font_block.clone();
                            ui.selectable_value(
                                &mut chosen,
                                String::new(),
                                format!("{latin} ({})", coverage.latin),
                            );
                            for (block, count) in &coverage.blocks {
                                ui.selectable_value(
                                    &mut chosen,
                                    block.name.to_string(),
                                    format!("{} ({count})", block.name),
                                );
                            }
                            if chosen != self.settings.font_block {
                                self.settings.font_block = chosen;
                                self.settings.font_page = 0;
                            }
                        });
                });
            response.response.labelled_by(label.id).on_hover_text(
                "The Unicode block to lay out; only blocks the font covers are listed",
            );
        });
        if ui
            .icon_button(true, icons::COPY, "Copy characters")
            .on_hover_text("Copy the characters of this page to the clipboard as text")
            .clicked()
        {
            self.copy_font_page_characters();
        }
        let pages = UnicodeBlock::named(&self.settings.font_block).map_or(1, |b| b.page_count());
        if pages > 1 {
            let page = self.settings.font_page.min(pages - 1);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(page > 0, egui::Button::new("Previous"))
                    .clicked()
                {
                    self.settings.font_page = page - 1;
                }
                ui.label(format!("Page {} of {pages}", page + 1));
                if ui
                    .add_enabled(page + 1 < pages, egui::Button::new("Next"))
                    .clicked()
                {
                    self.settings.font_page = page + 1;
                }
            });
        }
    }

    fn font_menu(&mut self, ui: &mut Ui, just_opened: bool) {
        if just_opened {
            self.font_filter.clear();
        }
        let filter = ui.add(
            egui::TextEdit::singleline(&mut self.font_filter)
                .hint_text("Filter")
                .desired_width(180.0),
        );
        filter
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Filter fonts"));
        if just_opened {
            filter.request_focus();
        }
        let needle = self.font_filter.to_lowercase();
        let matches = |name: &str| needle.is_empty() || name.to_lowercase().contains(&needle);
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                self.user_font_entries(ui, &matches);
                self.system_font_entries(ui, &matches);
            });
        ui.separator();
        if ui
            .icon_button(true, icons::SETTINGS, "Manage fonts…")
            .on_hover_text("Add or remove your own font files")
            .clicked()
        {
            self.show_app_settings(crate::preferences::SettingsPage::Fonts);
            ui.close();
        }
    }

    /// One font in the picker; choosing it closes the menu.
    fn font_choice(&mut self, ui: &mut Ui, font: FontRef, label: &str) {
        if ui
            .selectable_label(self.settings.font == font, label)
            .clicked()
        {
            self.settings.font = font;
            ui.close();
        }
    }

    /// A group heading of the picker.
    fn font_group_heading(ui: &mut Ui, name: &str) {
        ui.label(egui::RichText::new(name).strong().weak());
    }

    /// The "User fonts" group of the picker, with a small button beside the heading that adds one.
    fn user_font_entries(&mut self, ui: &mut Ui, matches: &dyn Fn(&str) -> bool) {
        let add = ui
            .horizontal(|ui| {
                Self::font_group_heading(ui, "User fonts");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.small_button("Add…")
                        .on_hover_text("Add font files in Settings")
                        .clicked()
                })
                .inner
            })
            .inner;
        let fonts = self.fonts.user_fonts();
        for font in fonts.iter().filter(|f| matches(&f.name)) {
            self.font_choice(ui, FontRef::User(font.name.clone()), &font.name);
        }
        if add {
            self.show_app_settings(crate::preferences::SettingsPage::Fonts);
            ui.close();
        }
    }

    /// The "System fonts" group of the picker.
    fn system_font_entries(&mut self, ui: &mut Ui, matches: &dyn Fn(&str) -> bool) {
        ui.add_space(2.0);
        ui.separator();
        Self::font_group_heading(ui, "System fonts");
        if self.fonts.is_scanning() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Loading system fonts…");
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        self.font_choice(ui, FontRef::Default, "Default (sans-serif)");
        for family in self
            .fonts
            .system_families()
            .into_iter()
            .filter(|f| matches(f))
        {
            self.font_choice(ui, FontRef::System(family.clone()), &family);
        }
    }

    fn image_source(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let name = self.settings.image_file.file_name().map_or_else(
                || "No file selected".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            // Right to left, so that the file name takes whatever width the buttons leave.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .icon_button(true, icons::CALCULATE, "Reload")
                    .on_hover_text("Read the file again, after changing it elsewhere (F5)")
                    .clicked()
                {
                    self.reload_and_recalculate();
                }
                if ui
                    .icon_button(true, icons::OPEN, "Open…")
                    .on_hover_text(
                        "DXF, PNG, BMP, PBM, JPEG, GIF, or TIFF. You can also drop a file on the window.",
                    )
                    .clicked()
                {
                    self.open_image_dialog();
                }
                // Read-only, so the name can be selected and copied but not edited.
                ui.add(
                    egui::TextEdit::singleline(&mut name.as_str())
                        .desired_width(f32::INFINITY)
                        .margin(egui::vec2(8.0, 6.0)),
                )
                .widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Image file")
                });
            });
        });
        CollapsingHeader::new(ui.section_heading("Bitmap tracing"))
            .show(ui, |ui| self.tracing_section(ui));
    }

    fn tracing_section(&mut self, ui: &mut Ui) {
        ui.segmented(
            &mut self.settings.tracer,
            &[
                (Tracer::Native, "Built in", "Trace with the built-in tracer"),
                (
                    Tracer::Potrace,
                    "Potrace",
                    "Trace with the potrace program, which must be installed",
                ),
            ],
        );
        egui::ComboBox::from_label("Turn policy")
            .selected_text(self.settings.bmp_turn_policy.name())
            .show_ui(ui, |ui| {
                for policy in TurnPolicy::ALL {
                    ui.selectable_value(&mut self.settings.bmp_turn_policy, *policy, policy.name());
                }
            })
            .response
            .on_hover_text("How to resolve pixel corners touched by two diagonal design pixels");
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: "",
        };
        ui.form_grid("tracing_grid", |ui| {
            form.number(
                ui,
                Number {
                    label: "Speckle size",
                    field: "bmp_turd_size",
                    tip: "Suppress speckles of up to this many pixels",
                    suffix: " px",
                    speed: 0.1,
                },
                &mut self.settings.bmp_turd_size,
            );
            form.number(
                ui,
                Number {
                    label: "Corner smoothing",
                    field: "bmp_alpha_max",
                    tip: "0 keeps corners sharp; 1.33 smooths them",
                    suffix: "",
                    speed: 0.01,
                },
                &mut self.settings.bmp_alpha_max,
            );
            form.number(
                ui,
                Number {
                    label: "Curve tolerance",
                    field: "bmp_opt_tolerance",
                    tip: "Tolerance for curve optimization",
                    suffix: "",
                    speed: 0.01,
                },
                &mut self.settings.bmp_opt_tolerance,
            );
            form.check(
                ui,
                "Curve optimization",
                "Allow simplification to join more curve",
                &mut self.settings.bmp_long_curve,
            );
        });
    }

    fn size_section(&mut self, ui: &mut Ui) {
        let is_text = self.settings.input_type.uses_font();
        let height_unit: &str = if self.settings.use_image_size && !is_text {
            PERCENT
        } else {
            self.unit()
        };
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let shaped = self.font_coverage.shaped;
        let s = &mut self.settings;
        ui.form_grid("size_grid", |ui| {
            form.number(
                ui,
                Number {
                    label: if is_text { "Height" } else { "Image height" },
                    field: "y_scale",
                    tip: "Height of a line of text, or of the whole image",
                    suffix: height_unit,
                    speed: 0.01,
                },
                &mut s.y_scale,
            );
            form.number(
                ui,
                Number {
                    label: "Width",
                    field: "x_scale",
                    tip: "Width, as a percentage of proportional",
                    suffix: PERCENT,
                    speed: 0.5,
                },
                &mut s.x_scale,
            );
            if !is_text {
                form.check(
                    ui,
                    "Height as % of file",
                    "Scale relative to the file's own size",
                    &mut s.use_image_size,
                );
            }
            if s.cut_type == CutType::Engrave {
                form.length(
                    ui,
                    "Line thickness",
                    "stroke_thickness",
                    "Width of engraved lines, normally the cutter diameter. Affects the preview, not the G-code.",
                    &mut s.stroke_thickness,
                );
            }
            if is_text {
                form.number(
                    ui,
                    Number {
                        label: "Line spacing",
                        field: "line_space",
                        tip: "Distance between lines, as a multiple of the text height",
                        suffix: " ×",
                        speed: 0.01,
                    },
                    &mut s.line_space,
                );
                ui.label(ui.control_label("Height from"))
                    .on_hover_text("Which characters determine the height");
                ui.segmented(&mut s.height_calc,
                    &[
                        (
                            HeightCalc::MaxUsed,
                            "Used",
                            "The tallest character in the text",
                        ),
                        (
                            HeightCalc::MaxAll,
                            "All",
                            "The tallest character in the font, so height stays constant",
                        ),
                    ],
                );
                ui.end_row();
                ui.label(ui.control_label("Justify"))
                    .on_hover_text("Alignment of multiple lines");
                ui.segmented(&mut s.justify,
                    &[
                        (Justify::Left, "Left", "Align left edges"),
                        (Justify::Center, "Center", "Center each line"),
                        (Justify::Right, "Right", "Align right edges"),
                    ],
                );
                ui.end_row();
                if s.input_type == InputType::Text {
                    ui.add_enabled_ui(shaped, |ui| {
                        form.check(
                            ui,
                            "Ligatures",
                            "Replace certain letter sequences, such as fi, fl, or ffi, with the single joined glyph the font designs for them. Turn off to engrave each letter separately. Applies to TrueType and OpenType fonts, not stroke fonts.",
                            &mut s.ligatures,
                        );
                    });
                }
            }
        });
    }

    /// Kerning, and the spacing that applies when the font's own spacing is not used.
    fn spacing_section(&mut self, ui: &mut Ui) {
        let shaped = self.font_coverage.shaped && self.settings.input_type == InputType::Text;
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: self.unit(),
        };
        let s = &mut self.settings;
        if s.input_type == InputType::Text {
            ui.form_grid("kerning_grid", |ui| {
                ui.add_enabled_ui(shaped, |ui| {
                    form.check(
                        ui,
                        "Kerning",
                        "Use the font's own spacing, including the adjustments that set pairs such as AV or To closer together than their letters alone would be. Turn off to set the spacing yourself with Character spacing and Word spacing below. Applies to TrueType and OpenType fonts, not stroke fonts.",
                        &mut s.kerning,
                    );
                });
            });
        }
        // A shaped font keeps its own spacing while kerning is on.
        let spacing_applies = !(shaped && s.kerning);
        if !spacing_applies {
            ui.weak("Turn off kerning to set the spacing yourself.");
        }
        ui.add_enabled_ui(spacing_applies, |ui| {
            ui.form_grid("spacing_grid", |ui| {
                form.number(
                    ui,
                    Number {
                        label: "Character spacing",
                        field: "char_space",
                        tip: "Gap between characters, as a percentage of the widest character. For TrueType and OpenType fonts without kerning, 25% keeps the font's own spacing; more or less loosens or tightens it.",
                        suffix: PERCENT,
                        speed: 0.5,
                    },
                    &mut s.char_space,
                );
                form.number(
                    ui,
                    Number {
                        label: "Word spacing",
                        field: "word_space",
                        tip: "Width of a space, as a percentage of the widest character. For TrueType and OpenType fonts without kerning, 100% is the font's own space.",
                        suffix: PERCENT,
                        speed: 0.5,
                    },
                    &mut s.word_space,
                );
            });
        });
    }

    fn position_section(&mut self, ui: &mut Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label("Work origin")
                .on_hover_text("Which point of the design is X0 Y0");
            ui.origin_grid(&mut self.settings.origin);
            if self.settings.input_type.is_surface() {
                ui.radio_value(&mut self.settings.origin, Origin::Default, "Bottom left")
                    .on_hover_text("The lower left corner of the area, as for Bot-Left");
            } else {
                ui.radio_value(&mut self.settings.origin, Origin::Default, "Design origin")
                    .on_hover_text("The start of the text baseline, or the origin of the file");
            }
            if self.settings.input_type == InputType::Text && self.settings.text_on_circle {
                ui.radio_value(
                    &mut self.settings.origin,
                    Origin::ArcCenter,
                    "Circle center",
                )
                .on_hover_text("The center of the circle that text is placed on");
            }
        });
        ui.add_space(4.0);
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        ui.compact_form_grid("position_grid", |ui| {
            form.length(
                ui,
                "X offset",
                "x_origin",
                "Added to all X coordinates",
                &mut s.x_origin,
            );
            form.length(
                ui,
                "Y offset",
                "y_origin",
                "Added to all Y coordinates",
                &mut s.y_origin,
            );
            if s.input_type.is_surface() {
                return;
            }
            form.number(
                ui,
                Number {
                    label: "Rotation",
                    field: "angle",
                    tip: "Rotation of the design",
                    suffix: DEGREES,
                    speed: 0.5,
                },
                &mut s.angle,
            );
            form.check(ui, "Mirror", "Mirror about a vertical line", &mut s.mirror);
            form.check(ui, "Flip", "Mirror about a horizontal line", &mut s.flip);
            let circle_applies = s.input_type == InputType::Text
                && s.text_on_circle
                && s.cut_type == CutType::Engrave;
            form.check(
                ui,
                if circle_applies { "Add circle" } else { "Add box" },
                "Surround the design. When V-carving this cuts the background instead of the design.",
                &mut s.add_box,
            );
            if s.add_box {
                form.length(
                    ui,
                    "Gap",
                    "box_gap",
                    "Distance between the design and the box",
                    &mut s.box_gap,
                );
            }
        });
        if self.settings.input_type == InputType::Text {
            self.circle_controls(ui);
        }
    }

    /// The switch that places text on a circle, and the controls that shape the circle.
    fn circle_controls(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let default_radius = match self.settings.units {
            rengrave_core::Units::Inches => 1.0,
            rengrave_core::Units::Millimeters => 25.0,
        };
        let s = &mut self.settings;
        let was_on = s.text_on_circle;
        ui.compact_form_grid("circle_switch_grid", |ui| {
            form.check(
                ui,
                "Text on a circle",
                "Place the text along a circle instead of a straight line",
                &mut s.text_on_circle,
            );
        });
        if s.text_on_circle && !was_on && s.text_radius == 0.0 {
            s.text_radius = default_radius;
        }
        if !s.text_on_circle {
            if s.origin == Origin::ArcCenter {
                s.origin = Origin::Default;
            }
            return;
        }
        ui.form_grid("circle_grid", |ui| {
            form.length(
                ui,
                "Radius",
                "text_radius",
                "Radius of the circle the text is placed on",
                &mut s.text_radius,
            );
            ui.label(ui.control_label("Side"))
                .on_hover_text("Whether characters stand outside or inside the circle");
            ui.segmented(
                &mut s.outer,
                &[
                    (true, "Outside", "Text stands outside the circle"),
                    (false, "Inside", "Text stands inside the circle"),
                ],
            );
            ui.end_row();
            ui.label(ui.control_label("Placement"))
                .on_hover_text("Whether text runs over the top or under the bottom of the circle");
            ui.segmented(
                &mut s.upper,
                &[
                    (true, "Top", "Text runs over the top"),
                    (false, "Bottom", "Text runs under the bottom"),
                ],
            );
            ui.end_row();
        });
    }

    fn unit(&self) -> &'static str {
        match self.settings.units {
            rengrave_core::Units::Inches => " in",
            rengrave_core::Units::Millimeters => " mm",
        }
    }

    fn toolpath_tab(&mut self, ui: &mut Ui) {
        if self.settings.input_type.is_surface() {
            CollapsingHeader::new(ui.section_heading("Surfacing"))
                .default_open(true)
                .show(ui, |ui| self.surfacing_section(ui));
            CollapsingHeader::new(ui.section_heading("Feeds and heights"))
                .default_open(true)
                .show(ui, |ui| self.machine_section(ui));
            return;
        }
        CollapsingHeader::new(ui.section_heading("Cut"))
            .default_open(true)
            .show(ui, |ui| {
                ui.segmented(
                    &mut self.settings.cut_type,
                    &[
                        (
                            CutType::VCarve,
                            "V-carve",
                            "Vary depth so that a shaped bit fills the outline",
                        ),
                        (
                            CutType::Engrave,
                            "Engrave",
                            "Follow the outline at constant depth",
                        ),
                    ],
                );
            });
        CollapsingHeader::new(ui.section_heading("Feeds and heights"))
            .default_open(true)
            .show(ui, |ui| self.machine_section(ui));
        if self.settings.is_v_carve() {
            CollapsingHeader::new(ui.section_heading("Bit"))
                .default_open(true)
                .show(ui, |ui| self.bit_section(ui));
            CollapsingHeader::new(ui.section_heading("Multi-pass"))
                .show(ui, |ui| self.multipass_section(ui));
            CollapsingHeader::new(ui.section_heading("Inlay"))
                .show(ui, |ui| self.inlay_section(ui));
            CollapsingHeader::new(ui.section_heading("Advanced V-carve"))
                .show(ui, |ui| self.advanced_carve_section(ui));
            CollapsingHeader::new(ui.section_heading("Cleanup"))
                .show(ui, |ui| self.cleanup_section(ui));
        }
    }

    fn machine_section(&mut self, ui: &mut Ui) {
        let unit = self.unit();
        let per_min = match self.settings.units {
            rengrave_core::Units::Inches => " in/min",
            rengrave_core::Units::Millimeters => " mm/min",
        };
        let speed = if unit.contains("mm") { 1.0 } else { 0.05 };
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        ui.form_grid("machine_grid", |ui| {
            form.number(
                ui,
                Number {
                    label: "Feed rate",
                    field: "feed",
                    tip: "Cutting speed",
                    suffix: per_min,
                    speed,
                },
                &mut s.feed,
            );
            form.number(
                ui,
                Number {
                    label: "Plunge rate",
                    field: "plunge",
                    tip: "Speed of vertical moves. Zero uses the feed rate.",
                    suffix: per_min,
                    speed,
                },
                &mut s.plunge,
            );
            form.length(
                ui,
                "Safe Z",
                "z_safe",
                "Height for rapid moves",
                &mut s.z_safe,
            );
            if s.input_type.is_surface() {
                form.length(
                    ui,
                    "Surface depth",
                    "z_cut",
                    "Z of the finished surface, below the top of the stock at Z0 (negative)",
                    &mut s.z_cut,
                );
            } else if s.cut_type == CutType::Engrave {
                form.length(
                    ui,
                    "Engrave depth",
                    "z_cut",
                    "Z of the engraving cut",
                    &mut s.z_cut,
                );
            }
        });
    }

    /// The bit, the sweep pattern, and the depth steps of a surfacing job.
    fn surfacing_section(&mut self, ui: &mut Ui) {
        ui.segmented(
            &mut self.settings.surface_pattern,
            &[
                (
                    SurfacePattern::ZigZag,
                    "Zig-zag",
                    "Back and forth, cutting on every stroke",
                ),
                (
                    SurfacePattern::OneWay,
                    "One-way",
                    "Every stroke runs the same way, with a rapid return between them",
                ),
                (
                    SurfacePattern::Spiral,
                    "Spiral",
                    "Concentric rectangles from the outside in",
                ),
            ],
        );
        ui.add_space(4.0);
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        let sweeps = s.surface_pattern != SurfacePattern::Spiral;
        ui.form_grid("surfacing_grid", |ui| {
            form.length(
                ui,
                "Bit diameter",
                "surface_dia",
                "Diameter of the surfacing bit or end mill",
                &mut s.surface_dia,
            );
            form.number(
                ui,
                Number {
                    label: "Step over",
                    field: "surface_step",
                    tip: "Distance between passes, as a percentage of the bit diameter",
                    suffix: PERCENT,
                    speed: 0.5,
                },
                &mut s.surface_step,
            );
            form.length(
                ui,
                "Overshoot",
                "surface_overshoot",
                "How far the center of the bit travels past each edge. Half the bit diameter \
                 takes it just clear of the stock.",
                &mut s.surface_overshoot,
            );
            form.length(
                ui,
                "Depth per pass",
                "surface_max_cut",
                "Deepest step of one pass (negative)",
                &mut s.surface_max_cut,
            );
            form.length(
                ui,
                "Finish stock",
                "surface_finish",
                "Material left by the roughing passes for a final pass. Zero for none.",
                &mut s.surface_finish,
            );
            if sweeps {
                form.check(
                    ui,
                    "Sweep along Y",
                    "Run the strokes along Y instead of X",
                    &mut s.surface_along_y,
                );
            }
            form.check(
                ui,
                "Climb milling",
                "Climb rather than conventional milling, for a clockwise spindle",
                &mut s.surface_climb,
            );
        });
    }

    fn bit_section(&mut self, ui: &mut Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            // Fill the width, so that the box lines up with the controls below it.
            ui.set_min_width(ui.available_width());
            // A framed group does not center itself, so pad by half the room left over, using the
            // width it had on the last frame.
            let id = ui.scope_id().with("bit_choice_width");
            let known: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
            let room = ui.available_width();
            let choice = ui
                .horizontal(|ui| {
                    // Without a known width, add nothing, so the panel is never pushed wider.
                    if known > 0.0 {
                        ui.add_space(((room - known) / 2.0).max(0.0));
                    }
                    ui.scope(|ui| {
                        ui.segmented(
                            &mut self.settings.bit_shape,
                            &[
                                (BitShape::VBit, "V-bit", "A pointed conical bit"),
                                (BitShape::Ball, "Ball nose", "A ball-nose end mill"),
                                (
                                    BitShape::Flat,
                                    "Straight",
                                    "A flat end mill, which clears only where it fits",
                                ),
                            ],
                        );
                    })
                    .response
                })
                .inner;
            if (choice.rect.width() - known).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(id, choice.rect.width()));
                ui.ctx().request_repaint();
            }
            ui.add_space(8.0);
            ui.vertical_centered(|ui| ui.bit_profile(&self.settings));
        });
        ui.add_space(4.0);
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        ui.form_grid("bit_grid", |ui| {
            if s.bit_shape == BitShape::VBit {
                form.number(
                    ui,
                    Number {
                        label: "Angle",
                        field: "v_bit_angle",
                        tip: "Included angle of the bit",
                        suffix: DEGREES,
                        speed: 0.5,
                    },
                    &mut s.v_bit_angle,
                );
            }
            form.length(
                ui,
                "Diameter",
                "v_bit_dia",
                "Diameter of the bit",
                &mut s.v_bit_dia,
            );
            form.length(
                ui,
                "Depth limit",
                "v_depth_limit",
                "Deepest allowed cut. Zero means the bit's full depth.",
                &mut s.v_depth_limit,
            );
            let dp = s.units.coord_decimals();
            ui.label(ui.control_label("Deepest cut"))
                .on_hover_text("The deepest Z this bit will reach");
            ui.monospace(format!("{:.dp$}{unit}", s.max_cut_depth()));
            ui.end_row();
        });
    }

    fn multipass_section(&mut self, ui: &mut Ui) {
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        ui.form_grid("multipass_grid", |ui| {
            form.length(
                ui,
                "Finish stock",
                "v_rough_stock",
                "Material left for the finish pass. Zero disables multi-pass cutting.",
                &mut s.v_rough_stock,
            );
            let enabled = s.v_rough_stock > 0.0;
            let label = ui.add_enabled(enabled, egui::Label::new("Depth per pass"));
            ui.add_enabled(
                enabled,
                egui::DragValue::new(&mut s.v_max_cut)
                    .speed(0.002)
                    .suffix(unit.to_string())
                    .max_decimals(5),
            )
            .labelled_by(label.id)
            .on_hover_text("Deepest step of each roughing pass (negative)");
            ui.end_row();
        });
    }

    fn inlay_section(&mut self, ui: &mut Ui) {
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        ui.form_grid("inlay_grid", |ui| {
            form.check(
                ui,
                "Prismatic cut",
                "Cut a plug for inlay work. Also add a box on the Design tab.",
                &mut s.inlay,
            );
            form.length(
                ui,
                "Overcut",
                "allowance",
                "Extra depth for the prismatic cut (negative)",
                &mut s.allowance,
            );
            form.check(
                ui,
                "Cut outside",
                "Cut on the opposite side of outlines",
                &mut s.v_flop,
            );
        });
    }

    fn advanced_carve_section(&mut self, ui: &mut Ui) {
        let unit = self.unit();
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        ui.form_grid("advanced_grid", |ui| {
            form.length(
                ui,
                "Step length",
                "v_step_len",
                "Distance between samples along outlines. Smaller is finer and slower.",
                &mut s.v_step_len,
            );
            form.number(
                ui,
                Number {
                    label: "Drive to corner",
                    field: "v_drive_corner",
                    tip: "Inside corners sharper than this cut all the way into the corner",
                    suffix: DEGREES,
                    speed: 0.5,
                },
                &mut s.v_drive_corner,
            );
            form.number(
                ui,
                Number {
                    label: "Step around corner",
                    field: "v_step_corner",
                    tip: "Outside corners beyond this gain extra samples around the corner",
                    suffix: DEGREES,
                    speed: 0.5,
                },
                &mut s.v_step_corner,
            );
            ui.label(ui.control_label("Limit by"))
                .on_hover_text("Which outlines limit the cut at each point");
            ui.segmented(
                &mut s.v_check_scope,
                &[
                    (CheckScope::All, "All", "The whole design"),
                    (
                        CheckScope::Char,
                        "Character",
                        "Only the current character, so characters may overlap",
                    ),
                ],
            );
            ui.end_row();
        });
    }

    fn cleanup_section(&mut self, ui: &mut Ui) {
        let unit = self.unit();
        ui.weak("Clears flat regions that the V-bit cannot reach.");
        let issues = self.issues.clone();
        let mut form = Form {
            issues: &issues,
            length_unit: unit,
        };
        let s = &mut self.settings;
        ui.form_grid("cleanup_grid", |ui| {
            form.length(
                ui,
                "Straight bit",
                "clean_dia",
                "Diameter of the straight cleanup bit",
                &mut s.clean_dia,
            );
            form.number(
                ui,
                Number {
                    label: "Step over",
                    field: "clean_step",
                    tip: "Distance between passes, as a percentage of the bit diameter",
                    suffix: PERCENT,
                    speed: 0.5,
                },
                &mut s.clean_step,
            );
            form.length(
                ui,
                "V-bit step",
                "clean_v",
                "Width of each V-bit cleanup pass. Zero disables the operation.",
                &mut s.clean_v,
            );
        });
        Grid::new("cleanup_ops").num_columns(5).show(ui, |ui| {
            ui.label("");
            for (name, tip) in [
                ("Perimeter", "A pass around the area"),
                ("X", "Passes along X"),
                ("Y", "Passes along Y"),
                ("Loops", "Concentric inward loops"),
            ] {
                ui.label(name).on_hover_text(tip);
            }
            ui.end_row();
            ui.label("Straight");
            let flop = self.settings.v_flop;
            let ops = &mut self.settings.clean_straight;
            ui.checkbox(&mut ops.perimeter, "")
                .on_hover_text("Straight perimeter");
            ui.checkbox(&mut ops.x, "").on_hover_text("Straight X");
            ui.checkbox(&mut ops.y, "").on_hover_text("Straight Y");
            ui.add_enabled(!flop, egui::Checkbox::without_text(&mut ops.loops))
                .on_hover_text("Straight loops");
            ui.end_row();
            ui.label("V-bit");
            let ops = &mut self.settings.clean_v_bit;
            ui.checkbox(&mut ops.perimeter, "")
                .on_hover_text("V-bit perimeter");
            ui.checkbox(&mut ops.x, "").on_hover_text("V-bit X");
            ui.checkbox(&mut ops.y, "").on_hover_text("V-bit Y");
            ui.checkbox(&mut ops.loops, "").on_hover_text("V-bit loops");
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.can_write_gcode(),
                    egui::Button::new("Calculate cleanup"),
                )
                .clicked()
            {
                self.calculate_cleanup();
            }
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.has_cleanup(CleanupBit::Straight),
                    egui::Button::new("Save straight…"),
                )
                .clicked()
            {
                self.save_cleanup(CleanupBit::Straight);
            }
            if ui
                .add_enabled(
                    self.has_cleanup(CleanupBit::VBit),
                    egui::Button::new("Save V-bit…"),
                )
                .clicked()
            {
                self.save_cleanup(CleanupBit::VBit);
            }
        });
    }

    fn output_tab(&mut self, ui: &mut Ui) {
        CollapsingHeader::new(ui.section_heading("G-code format"))
            .default_open(true)
            .show(ui, |ui| {
                let unit = self.unit();
                let issues = self.issues.clone();
                let mut form = Form {
                    issues: &issues,
                    length_unit: unit,
                };
                let s = &mut self.settings;
                ui.form_grid("format_grid", |ui| {
                    ui.label(ui.control_label("Arcs"))
                        .on_hover_text("How curves are written");
                    ui.segmented(
                        &mut s.arc_fit,
                        &[
                            (
                                ArcFit::None,
                                "Lines",
                                "Lines only; works with every controller",
                            ),
                            (ArcFit::Center, "Center", "G2/G3 with I and J"),
                            (ArcFit::Radius, "Radius", "G2/G3 with R"),
                        ],
                    );
                    ui.end_row();
                    form.length(
                        ui,
                        "Accuracy",
                        "accuracy",
                        "Allowed deviation when simplifying paths",
                        &mut s.accuracy,
                    );
                    form.number(
                        ui,
                        Number {
                            label: "Arc angle",
                            field: "seg_arc",
                            tip: "Angular step for flattening curves in fonts and drawings",
                            suffix: DEGREES,
                            speed: 0.1,
                        },
                        &mut s.seg_arc,
                    );
                    let mut use_variables = !s.disable_variables;
                    form.check(
                        ui,
                        "Use #1 and #2 variables",
                        "Write Z values as variables, for editing at the controller",
                        &mut use_variables,
                    );
                    s.disable_variables = !use_variables;
                    form.check(
                        ui,
                        "Omit comments",
                        "Leave out comments, including recoverable settings",
                        &mut s.no_comments,
                    );
                });
                let defaults = Settings::default();
                ui.resettable_text(
                    "Header",
                    "Written before the first move. | starts a new line.",
                    &mut s.g_pre,
                    &defaults.g_pre,
                );
                ui.resettable_text(
                    "Footer",
                    "Written after the last move. | starts a new line.",
                    &mut s.g_post,
                    &defaults.g_post,
                );
            });
        let controller_issues = self.settings.controller_issues();
        if !controller_issues.is_empty() {
            for issue in &controller_issues {
                ui.colored_label(ui.visuals().warn_fg_color, issue);
            }
            if self.settings.has_removable_codes()
                && ui
                    .button("Remove blending codes")
                    .on_hover_text("Remove G64 and G61.1, keeping the rest of the line")
                    .clicked()
            {
                self.settings.remove_unsupported_codes();
            }
        }
        CollapsingHeader::new(ui.section_heading("Export"))
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("SVG…").clicked() {
                        self.save_svg();
                    }
                    if ui.button("DXF…").clicked() {
                        self.save_dxf(false);
                    }
                    if ui.button("DXF, closed…").clicked() {
                        self.save_dxf(true);
                    }
                    if ui.button("Settings…").clicked() {
                        self.save_settings();
                    }
                });
            });
        if let Some(design) = self.design().cloned() {
            CollapsingHeader::new(ui.section_heading("Job summary"))
                .default_open(true)
                .show(ui, |ui| {
                    let unit = self.unit();
                    let dp = self.settings.units.coord_decimals();
                    let b = design.bounds;
                    Grid::new("summary_grid").num_columns(2).show(ui, |ui| {
                        ui.label("Size");
                        ui.monospace(format!("{:.dp$} × {:.dp$}{unit}", b.width(), b.height()));
                        ui.end_row();
                        ui.label("X range");
                        ui.monospace(format!("{:.dp$} to {:.dp$}", b.min_x, b.max_x));
                        ui.end_row();
                        ui.label("Y range");
                        ui.monospace(format!("{:.dp$} to {:.dp$}", b.min_y, b.max_y));
                        ui.end_row();
                        if self.settings.is_v_carve() {
                            ui.label("Deepest cut");
                            ui.monospace(format!("{:.dp$}{unit}", self.settings.max_cut_depth()));
                            ui.end_row();
                        }
                        if self.can_write_gcode()
                            && let Ok(lines) = self.gcode()
                        {
                            ui.label("G-code lines");
                            ui.monospace(lines.len().to_string());
                            ui.end_row();
                        }
                    });
                });
        }
    }
}
