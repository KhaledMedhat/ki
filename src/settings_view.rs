//! The Settings tab: categories on the left, a search box over everything, rows of
//! switches and steppers, and the keyboard shortcuts list as one category.

use settings::{CATS, Cat, DEFS, Key, Kind};

use super::*;

/// A row of the list: a setting, or (while searching) a command's shortcuts.
#[derive(Clone, Copy, PartialEq)]
enum Row {
    Setting(Key),
    Command(usize),
}

impl Ki {
    pub(crate) fn open_settings(&mut self, cat: Option<Cat>) {
        match self
            .tabs
            .iter()
            .position(|t| matches!(t.doc, Doc::Settings))
        {
            Some(i) => self.show_tab(i),
            None => self.push_tab("Settings".into(), Doc::Settings),
        }
        if let Some(c) = cat {
            self.set_cat = c;
            self.set_query.clear();
        }
        self.set_sel = 0;
        self.shortcuts = ShortcutsUi::default();
        self.field = (self.set_cat != Cat::Shortcuts).then_some(Field::Settings);
    }

    pub(crate) fn on_settings_tab(&self) -> bool {
        self.active_tab()
            .is_some_and(|t| matches!(t.doc, Doc::Settings))
    }

    fn settings_rows(&self) -> Vec<Row> {
        let q = self.set_query.trim();
        if q.is_empty() {
            return DEFS
                .iter()
                .filter(|d| d.cat == self.set_cat)
                .map(|d| Row::Setting(d.key))
                .collect();
        }
        let ql = q.to_lowercase();
        let commands = COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, c)| c.2.to_lowercase().contains(&ql) || c.4.to_lowercase().contains(&ql))
            .map(|(i, _)| Row::Command(i));
        settings::matching(q)
            .into_iter()
            .map(Row::Setting)
            .chain(commands)
            .collect()
    }

    /// Sets a value, puts it to work and saves the file.
    pub(crate) fn change_setting(&mut self, k: Key, v: f32) {
        match DEFS[k as usize].kind {
            // Only Reset comes here for text: back to the default.
            Kind::Text(_) => self.settings.set_text(DEFS[k as usize].id, ""),
            _ => self.settings.set(k, v),
        }
        if k == Key::Theme {
            // A built-in theme takes over from an Open VSX one.
            self.settings.set_text("appearance.customTheme", "");
        }
        self.apply_setting(k);
        self.save_settings();
    }

    pub(crate) fn save_settings(&mut self) {
        if let Err(e) = self.settings.save() {
            self.status = Some(format!("Could not save settings: {e}").into());
        }
    }

    /// Makes a setting's current value take effect.
    pub(crate) fn apply_setting(&mut self, k: Key) {
        let s = &self.settings;
        match k {
            Key::FontSize | Key::TermFontSize => {
                set_text_sizes(s.get(Key::FontSize), s.get(Key::TermFontSize))
            }
            Key::TabSize => {
                editor::set_tab_size(s.get(Key::TabSize) as usize);
                for t in &mut self.tabs {
                    if let Doc::File { buf, .. } = &mut t.doc {
                        buf.relayout();
                    }
                }
            }
            Key::Zoom => set_zoom(s.get(Key::Zoom) as u32),
            Key::Theme | Key::Accent => {
                set_theme(s.get(Key::Theme) as usize, s.get(Key::Accent) as usize);
                crate::theme::set_custom(crate::openvsx::palette_for(s.text("appearance.customTheme")));
                crate::openvsx::set_icon_theme(s.text("appearance.iconTheme"));
                // Syntax colours are baked into each line: redo them.
                for t in &mut self.tabs {
                    if let Doc::File { buf, .. } = &mut t.doc {
                        buf.relayout();
                    }
                }
            }
            Key::AutoClose => editor::set_auto_close(s.on(Key::AutoClose)),
            Key::SidebarWidth => self.sidebar_w = s.get(Key::SidebarWidth),
            Key::Exclude => {
                set_exclude(s.text_of(Key::Exclude));
                self.tree_refresh();
                self.files.clear();
            }
            _ => {}
        }
    }

    pub(crate) fn apply_all_settings(&mut self) {
        for d in DEFS {
            self.apply_setting(d.key);
        }
    }

    /// Keys on the settings list (not the search box). False: not ours.
    pub(crate) fn settings_key(&mut self, key: &str) -> bool {
        let rows = self.settings_rows();
        if rows.is_empty() {
            return false;
        }
        let n = rows.len();
        let sel = self.set_sel.min(n - 1);
        match (key, rows[sel]) {
            ("up", _) if sel == 0 => self.field = Some(Field::Settings),
            ("up", _) => self.set_sel = sel - 1,
            ("down", _) => self.set_sel = (sel + 1).min(n - 1),
            ("space" | "enter", Row::Setting(k)) => self.step_setting(k, 0.),
            ("left", Row::Setting(k)) => self.step_setting(k, -1.),
            ("right", Row::Setting(k)) => self.step_setting(k, 1.),
            ("space" | "enter", Row::Command(i)) => self.go_to_shortcut(i),
            _ => return false,
        }
        true
    }

    /// Toggles (dir 0) or steps a number by `dir` steps.
    fn step_setting(&mut self, k: Key, dir: f32) {
        let d = &DEFS[k as usize];
        let v = self.settings.get(k);
        match d.kind {
            Kind::Toggle if dir == 0. => self.change_setting(k, 1. - v),
            Kind::Number { step, .. } if dir != 0. => self.change_setting(k, v + dir * step),
            Kind::Choice(names) => {
                let n = names.len() as f32;
                let d = if dir == 0. { 1. } else { dir };
                self.change_setting(k, (v + d + n) % n);
            }
            _ => {}
        }
    }

    fn go_to_shortcut(&mut self, i: usize) {
        self.set_cat = Cat::Shortcuts;
        self.set_query.clear();
        self.field = None;
        self.shortcuts = ShortcutsUi {
            sel: i,
            ..Default::default()
        };
        self.shortcuts.scroll.scroll_to_item(i + 2);
    }

    pub(crate) fn settings_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let searching = !self.set_query.trim().is_empty();
        let rows = self.settings_rows();
        let count = |c: Cat| {
            rows.iter()
                .filter(|r| match r {
                    Row::Setting(k) => DEFS[*k as usize].cat == c,
                    Row::Command(_) => c == Cat::Shortcuts,
                })
                .count()
        };
        let nav = div()
            .w(u(232.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(u(2.))
            .pt(u(20.))
            .px(u(12.))
            .border_r_1()
            .border_color(rgba(LINE))
            .child(
                div()
                    .px(u(10.))
                    .pb(u(14.))
                    .text_size(u(UI_SIZE + 6.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(TEXT_STRONG))
                    .child("Settings"),
            )
            .children(CATS.iter().map(|&(c, label, ic)| {
                let on = !searching && c == self.set_cat;
                let n = count(c);
                div()
                    .id(("set-cat", c as usize))
                    .h(u(ROW_H + 2.))
                    .px(u(10.))
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .rounded(u(R_ROW))
                    .cursor_pointer()
                    .text_color(rgba(if on { TEXT_STRONG } else { TEXT_2 }))
                    .when(on, |d| d.bg(rgba(SELECT)))
                    .when(searching && n == 0, |d| d.opacity(0.45))
                    .hover(|d| d.bg(rgba(ACCENT_HOVER)))
                    .child(icon_sized(
                        ic,
                        if on { TEXT_STRONG } else { TEXT_2 },
                        ICON_SM,
                    ))
                    .child(clip(label))
                    .child(div().flex_1())
                    .when(searching && n > 0, |d| {
                        d.child(
                            div()
                                .text_size(u(TINY_SIZE))
                                .text_color(rgba(TEXT_3))
                                .child(n.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_settings(Some(c));
                        cx.notify();
                    }))
            }));
        let search = div()
            .px(u(24.))
            .pt(u(20.))
            .pb(u(8.))
            .child(div().max_w(u(760.)).child(self.text_field(
                "settings-search",
                Field::Settings,
                "Search settings and shortcuts",
                cx,
            )));
        let body = if !searching && self.set_cat == Cat::Shortcuts {
            self.shortcuts_view(cx)
        } else {
            let sel =
                (self.field.is_none()).then_some(self.set_sel.min(rows.len().saturating_sub(1)));
            let mut list = div()
                .id("settings-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(u(24.))
                .pt(u(8.))
                .pb(u(24.))
                .flex()
                .flex_col()
                .gap(u(2.));
            if rows.is_empty() {
                list = list.child(
                    div()
                        .px(u(12.))
                        .pt(u(12.))
                        .text_color(rgba(TEXT_3))
                        .child("No setting or shortcut matches. Try another word."),
                );
            }
            let mut last: Option<Cat> = None;
            for (i, r) in rows.iter().enumerate() {
                let cat = match r {
                    Row::Setting(k) => DEFS[*k as usize].cat,
                    Row::Command(_) => Cat::Shortcuts,
                };
                if last != Some(cat) {
                    let name = CATS.iter().find(|c| c.0 == cat).map_or("", |c| c.1);
                    list = list.child(
                        div()
                            .px(u(12.))
                            .pt(u(if last.is_some() { 18. } else { 6. }))
                            .pb(u(6.))
                            .text_size(u(SMALL_SIZE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(TEXT_2))
                            .child(name),
                    );
                    last = Some(cat);
                }
                list = list.child(self.settings_row(i, *r, sel == Some(i), cx));
            }
            let h = self.sh("settings-list");
            let list = list.track_scroll(&h).when(!searching && self.set_cat == Cat::Agents, |l| l.child(self.agent_cards(cx)))
                .when(!searching && self.set_cat == Cat::Files, |l| l.child(self.workspace_card(cx)))
            .child(
                div()
                    .px(u(12.))
                    .pt(u(14.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(6.))
                    .text_size(u(SMALL_SIZE))
                    .text_color(rgba(TEXT_3))
                    .child(format!("Saved to {}", settings::Settings::file().display()))
                    .child(pill_button("set-json", "Edit as JSON", false).h(u(26.)).on_click(cx.listener(|this, _, window, cx| {
                        this.run(Cmd::SettingsJson, window, cx);
                        cx.notify();
                    })))
                    .child(pill_button("set-project", "This project's settings", false).h(u(26.)).on_click(cx.listener(|this, _, window, cx| {
                        this.run(Cmd::ProjectSettings, window, cx);
                        cx.notify();
                    }))),
            );
            self.smooth("settings-list", h, list, cx).into_any_element()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(nav)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(search)
                    .child(body),
            )
            .into_any_element()
    }

    fn settings_row(
        &self,
        i: usize,
        r: Row,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (label, about) = match r {
            Row::Setting(k) => (DEFS[k as usize].label, DEFS[k as usize].about),
            Row::Command(c) => (COMMANDS[c].2, COMMANDS[c].4),
        };
        let control = match r {
            Row::Setting(k) => self.setting_control(k, cx).into_any_element(),
            Row::Command(c) => div()
                .flex()
                .gap(u(4.))
                .children(
                    self.keymap
                        .get(COMMANDS[c].0)
                        .first()
                        .map(|b| keymap::pretty(b))
                        .into_iter()
                        .flat_map(|p| {
                            p.split([' ', ','])
                                .filter(|s| !s.is_empty())
                                .map(|s| kbd(s.to_string()))
                                .collect::<Vec<_>>()
                        }),
                )
                .into_any_element(),
        };
        div()
            .id(("set-row", i))
            .group("set-row")
            .max_w(u(760.))
            .min_h(u(ITEM_H + 16.))
            .py(u(8.))
            .px(u(12.))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(16.))
            .rounded(u(R_ROW))
            .border_2()
            .border_color(rgba(if selected { FOCUS } else { 0 }))
            .when(selected, |d| d.bg(rgba(SELECT)))
            .hover(|d| d.bg(rgba(ACCENT_HOVER)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(8.))
                            .child(div().text_color(rgba(TEXT_STRONG)).child(label))
                            .when(matches!(r, Row::Setting(k) if self.settings.from_project(k)), |d| {
                                d.child(
                                    div()
                                        .px(u(6.))
                                        .rounded(u(4.))
                                        .bg(rgba(RAISED))
                                        .text_size(u(TINY_SIZE))
                                        .text_color(rgba(TEXT_2))
                                        .child("Set by this project"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(u(SMALL_SIZE))
                            .text_color(rgba(TEXT_3))
                            .child(about),
                    ),
            )
            .when_some(
                match r {
                    Row::Setting(k) if !self.settings.is_default(k) => Some(k),
                    _ => None,
                },
                |d, k| {
                    d.child(
                        div()
                            .id(("set-reset", i))
                            .h(u(28.))
                            .px(u(8.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(u(6.))
                            .rounded(u(R_ROW))
                            .cursor_pointer()
                            .text_size(u(SMALL_SIZE))
                            .text_color(rgba(TEXT_2))
                            .when(!selected, |d| {
                                d.invisible().group_hover("set-row", |s| s.visible())
                            })
                            .hover(|s| s.bg(rgba(ACCENT_HOVER)).text_color(rgba(TEXT_STRONG)))
                            .child(icon_sized("rotate-ccw", TEXT_2, ICON_SM))
                            .child("Reset")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.change_setting(k, DEFS[k as usize].default);
                                cx.notify();
                            })),
                    )
                },
            )
            .child(control)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.field = None;
                this.set_sel = i;
                if let Row::Command(c) = r {
                    this.go_to_shortcut(c);
                }
                cx.notify();
            }))
    }

    fn setting_control(&self, k: Key, cx: &mut Context<Self>) -> Div {
        let v = self.settings.get(k);
        match DEFS[k as usize].kind {
            Kind::Text(_) => {
                let editing = self.field == Some(Field::SetText(k));
                let value = if editing { self.set_draft.clone() } else { self.settings.text_of(k).to_string() };
                div().w(u(300.)).flex_none().child(
                    div()
                        .id(("set-text", k as usize))
                        .h(u(30.))
                        .px(u(10.))
                        .flex()
                        .items_center()
                        .rounded(u(R_ROW))
                        .bg(rgba(OVERLAY))
                        .border_1()
                        .border_color(rgba(if editing { FOCUS } else { LINE_STRONG }))
                        .cursor_text()
                        .text_size(u(SMALL_SIZE))
                        .text_color(rgba(TEXT_STRONG))
                        .child(clip_path(value))
                        .when(editing, |d| d.child(div().w(u(2.)).h(u(16.)).flex_none().bg(rgba(TEXT_STRONG))))
                        .tooltip(tip("Click to change; Enter keeps it, Esc cancels", None))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_draft = this.settings.text_of(k).to_string();
                            this.field = Some(Field::SetText(k));
                            cx.notify();
                        })),
                )
            }
            Kind::Toggle => {
                let on = v != 0.;
                div().child(
                    div()
                        .id(("set-toggle", k as usize))
                        .w(u(40.))
                        .h(u(22.))
                        .px(u(3.))
                        .flex()
                        .items_center()
                        .when(on, |d| d.justify_end())
                        .rounded_full()
                        .cursor_pointer()
                        .bg(rgba(if on { FOCUS } else { RAISED }))
                        .border_1()
                        .border_color(rgba(if on { FOCUS } else { LINE_STRONG }))
                        .child(div().size(u(15.)).rounded_full().bg(rgba(if on {
                            TEXT_STRONG
                        } else {
                            TEXT_2
                        })))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.change_setting(k, if on { 0. } else { 1. });
                            cx.notify();
                        })),
                )
            }
            Kind::Choice(names) => div()
                .flex()
                .flex_none()
                .flex_wrap()
                .justify_end()
                .max_w(u(420.))
                .gap(u(4.))
                .children(names.iter().enumerate().map(|(i, name)| {
                    let on = v as usize == i && !(k == Key::Theme && crate::theme::custom_on());
                    // Shells that are not installed can still be picked, but say so.
                    let missing = k == Key::Shell
                        && terminal::KINDS
                            .get(i)
                            .is_some_and(|s| !self.shells.contains(&s.0));
                    div()
                        .id(("set-choice", k as usize * 100 + i))
                        .h(u(28.))
                        .px(u(10.))
                        .flex()
                        .items_center()
                        .rounded(u(R_ROW))
                        .cursor_pointer()
                        .text_size(u(SMALL_SIZE))
                        .border_1()
                        .border_color(rgba(if on { FOCUS } else { LINE_STRONG }))
                        .bg(rgba(if on { SELECT } else { OVERLAY }))
                        .text_color(rgba(if on { TEXT_STRONG } else { TEXT_2 }))
                        .when(missing, |d| d.opacity(0.45))
                        .hover(|d| d.bg(rgba(ACCENT_HOVER)))
                        .gap(u(6.))
                        .when(k == Key::Theme, |d| {
                            // The theme's background with its accent in the middle.
                            let (bg, accent) = theme_swatch(i);
                            d.child(
                                div()
                                    .size(u(14.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(gpui::rgba(bg))
                                    .border_1()
                                    .border_color(rgba(LINE_STRONG))
                                    .child(div().size(u(6.)).rounded_full().bg(gpui::rgba(accent))),
                            )
                        })
                        .when(k == Key::Accent, |d| {
                            d.child(div().size(u(10.)).rounded_full().bg(gpui::rgba(accent_swatch(i))))
                        })
                        .child(*name)
                        .when(missing, |d| {
                            d.tooltip(tip("Not installed on this computer", None))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.change_setting(k, i as f32);
                            cx.notify();
                        }))
                })),
            Kind::Number {
                min,
                max,
                step,
                unit,
            } => {
                let button = |id: &'static str, ic: &str, enabled: bool, d: f32| {
                    icon_button((id, k as usize), ic)
                        .size(u(28.))
                        .when(!enabled, |b| b.opacity(0.35))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.change_setting(k, v + d);
                            cx.notify();
                        }))
                };
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(2.))
                    .p(u(2.))
                    .rounded(u(R_ROW))
                    .bg(rgba(OVERLAY))
                    .border_1()
                    .border_color(rgba(LINE_STRONG))
                    .child(button("set-minus", "minus", v > min, -step))
                    .child(
                        div()
                            .w(u(84.))
                            .flex()
                            .justify_center()
                            .text_color(rgba(TEXT_STRONG))
                            .child(format!("{} {unit}", v as i64)),
                    )
                    .child(button("set-plus", "plus", v < max, step))
            }
        }
    }
}
