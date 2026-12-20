//! The editor's frame: the menu bar, the toolbar, the status bar.

use super::*;

pub struct EditorUi<'a> {
    pub ed: &'a mut Editor,
    pub lib: &'a Library,
    pub thumbs: &'a HashMap<String, Option<Thumb>>,
    pub wanted: &'a mut Vec<(String, bool)>,
    pub swatches: &'a HashMap<String, egui::TextureHandle>,
    pub wanted_swatches: &'a mut Vec<String>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub game_found: bool,
    pub texture_files: &'a [String],
    pub prefs: &'a Prefs,
    pub status: Status,
}

/// The editor's interface; returns the 3D view's rectangle and whether the mouse is over
/// it (and not over a window on top of it).
pub fn editor(root: &mut egui::Ui, st: &mut UiState, u: EditorUi, actions: &mut Vec<Action>) -> (egui::Rect, bool) {
    let EditorUi { ed, lib, thumbs, wanted, swatches, wanted_swatches, can_undo, can_redo, game_found, texture_files, prefs, status } = u;
    menu_bar(root, st, ed, can_undo, can_redo, game_found, prefs, actions);
    toolbar(root, st, ed, can_undo, can_redo, game_found, actions);
    // (the panels below fill in the help; the status bar shows last frame's)
    let help_line = st.status_help.take();
    status_bar(root, help_line, st, ed, &status);
    egui::Panel::left("tool panel").resizable(true).default_size(290.0).size_range(240.0..=480.0).frame(panel_frame()).show(root, |ui| {
        tool_panel(ui, st, ed, lib, thumbs, wanted, swatches, wanted_swatches, actions);
    });
    egui::Panel::right("properties").resizable(true).default_size(270.0).size_range(220.0..=420.0).frame(panel_frame()).show(root, |ui| {
        // (a road's rows of objects can make it long; a row wider than the panel scrolls
        // sideways instead of widening it: the map view shrank and slid away under the click)
        egui::ScrollArea::both().id_salt("properties scroll").auto_shrink([false, false]).show(ui, |ui| {
            properties(ui, st, ed, lib, actions);
        });
    });
    let favourites = st.favourites.clone();
    st.assets.panel(root, ed, lib, thumbs, wanted, &favourites, texture_files, swatches, wanted_swatches, actions);
    let mut view = (egui::Rect::NOTHING, false);
    egui::CentralPanel::default().frame(Frame::NONE).show(root, |ui| {
        let rect = ui.max_rect();
        let resp = ui.interact(rect, Id::new("viewport"), Sense::hover());
        view = (rect, resp.contains_pointer());
        ui.painter().rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, pal().border), egui::StrokeKind::Inside);
        if let (Some(doc), Some(cam)) = (&ed.doc, status.cam) {
            if let Some(p) = st.minimap.show(ui, rect, doc, lib, cam, ed.moving()) {
                actions.push(Action::LookAt(p));
            }
        }
    });
    let ctx = root.ctx().clone();
    // the round 2D / 3D switch at the top right of the view
    if view.0.is_positive() {
        let at = egui::Pos2::new(view.0.right() - 46.0, view.0.top() + 12.0);
        egui::Area::new(Id::new("view 2d 3d")).fixed_pos(at).order(egui::Order::Middle).show(&ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
            let p = ui.painter();
            p.circle_filled(rect.center(), 17.0, if resp.is_pointer_button_down_on() { pal().widget_active } else if resp.hovered() { pal().widget_hover } else { pal().window });
            p.circle_stroke(rect.center(), 17.0, Stroke::new(1.5, if st.view_2d { pal().accent } else { pal().widget_stroke_hover }));
            p.text(rect.center(), egui::Align2::CENTER_CENTER, if st.view_2d { "3D" } else { "2D" }, egui::FontId::proportional(13.0), pal().text_strong);
            let key = crate::controls::key_hint(crate::controls::Cmd::View2d);
            if resp.on_hover_text(if st.view_2d { format!("{}{key}", tr("Back to the 3D view", "Вернуться в 3D")) } else { format!("{}{key}", tr("The plan view from above, north up", "Вид сверху, север вверху")) }).clicked() {
                st.view_2d = !st.view_2d;
            }
        });
    }
    texture_picker(&ctx, st, texture_files, swatches, wanted_swatches, actions);
    controls(&ctx, st, prefs, actions);
    about(&ctx, st);
    st.check.window(&ctx, ed, lib, actions);
    st.find.window(&ctx, ed, lib, actions);
    st.groups.window(&ctx, ed, lib, actions);
    history_window(&ctx, st, ed, actions);
    st.merge.window(&ctx, ed, lib);
    st.plan.window(&ctx, ed);
    st.hammer.windows(&ctx, ed, lib, actions);
    crate::ui_palette::window(&ctx, st, ed, actions);
    super::quick_dialog::window(&ctx, st, ed);
    st.vcs.window(&ctx, ed, actions);
    st.lidar.windows(&ctx, ed, lib, status.cam.map(|c| c.eye));
    if let Some(doc) = &ed.doc {
        crate::doc::safe::versions_window(&ctx, &mut st.versions_open, &doc.dir, actions);
    }
    view
}

/// What "let time run" means (View > Time of day): in Plain day the view is lit by a fixed
/// daylight, so ticking the clock starts an hour to run from - noon - rather than leaving a
/// checkbox that does nothing. "At an hour" keeps the hour already chosen.
pub(crate) fn let_time_run(st: &mut UiState, on: bool) {
    st.time_flows = on;
    if on && st.daytime.is_none() {
        st.daytime = Some(12.0);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn menu_bar(root: &mut egui::Ui, st: &mut UiState, ed: &mut Editor, can_undo: bool, can_redo: bool, game_found: bool, prefs: &Prefs, actions: &mut Vec<Action>) {
    // (the keys as the user set them, not the defaults)
    use crate::controls::{key_text as key, Cmd};
    egui::Panel::top("menu").frame(Frame::new().fill(pal().bar).inner_margin(Margin::symmetric(6, 2))).show(root, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button(tr("File", "Файл"), |ui| {
                if menu_item(ui, Icon::NewFile, tr("New map…", "Новая карта…"), "", true) {
                    st.new_map = Some(Default::default());
                }
                if menu_item(ui, Icon::Open, tr("Open map…", "Открыть карту…"), "", true) {
                    actions.push(Action::OpenDialog);
                }
                ui.menu_button(icons::labelled(Icon::Map, tr("Recent maps", "Недавние карты")), |ui| {
                    let recent: Vec<PathBuf> = prefs.recent.iter().map(PathBuf::from).filter(|p| p.is_file()).collect();
                    if recent.is_empty() {
                        ui.label(RichText::new(tr("(none)", "(нет)")).color(pal().text_dim));
                    }
                    for p in recent {
                        let name = p.parent().and_then(|d| d.file_name()).map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                        if ui.button(name).clicked() {
                            actions.push(Action::Open(p));
                        }
                    }
                });
                ui.separator();
                if menu_item(ui, Icon::Save, tr("Save", "Сохранить"), &key(Cmd::Save), true) {
                    actions.push(Action::Save);
                }
                if menu_item(ui, Icon::Refresh, tr("Reload from disk", "Загрузить с диска"), "", ed.doc.as_ref().map(|d| !d.fresh).unwrap_or(false)) {
                    actions.push(Action::ReloadFromDisk);
                }
                // (how the map and the content follow other programs' changes: settings, kept
                // out of the way of the commands)
                ui.menu_button(icons::labelled(Icon::Update, tr("Reload automatically", "Автоперезагрузка")), |ui| {
                    let mut map_watch = !prefs.map_watch_off;
                    if check(ui, &mut map_watch, tr("Reload the map when its files change", "Перезагружать карту при изменении её файлов")).on_hover_text(tr("On: what another program (OMSI 2's editor, a tool) writes into the map's files is read in by itself, every two seconds. Off: the map stays as it is until you choose Reload from disk", "Включено: то, что другая программа (редактор OMSI 2, утилита) записала в файлы карты, подгружается само каждые две секунды. Выключено: карта остаётся как есть, пока вы не выберете «Загрузить с диска»")).clicked() {
                        actions.push(Action::SetMapWatch(map_watch));
                    }
                    let mut content_watch = !prefs.content_watch_off;
                    if check(ui, &mut content_watch, tr("Reload objects and textures when their files change", "Перезагружать объекты и текстуры при изменении их файлов")).on_hover_text(tr("On: objects, roads and textures added or changed in the content folder or the installation show in the catalogue and the view by themselves. Off: they are read when the map is opened again", "Включено: объекты, дороги и текстуры, добавленные или изменённые в папке контента или в установке, сами появляются в каталоге и на виде. Выключено: они читаются при следующем открытии карты")).clicked() {
                        actions.push(Action::SetContentWatch(content_watch));
                    }
                });
                // (two kinds of going back: the files the last saves replaced, and every version kept)
                if ui.button(icons::labelled(Icon::Backup, tr("Earlier versions…", "Прошлые версии…"))).on_hover_text(tr("The files each of the last 10 saves replaced: put the map back as it was before one of them", "Файлы, заменённые каждым из 10 последних сохранений: вернуть карту к виду до одного из них")).clicked() {
                    st.versions_open = true;
                }
                if ui.button(icons::labelled(Icon::History, tr("History and branches…", "История и ветки…"))).on_hover_text(tr("Every version the map was saved as: what changed, branches, merging, proposals", "Все сохранённые версии карты: что изменилось, ветки, слияние, предложения")).clicked() {
                    st.vcs.open = true;
                }
                ui.separator();
                if menu_item(ui, Icon::Import, tr("Import assets…", "Импорт ассетов…"), "", true) {
                    actions.push(Action::Import);
                }
                if menu_item(ui, Icon::Share, tr("Export map for sharing…", "Экспорт карты для обмена…"), "", true) {
                    actions.push(Action::Export);
                }
                if menu_item(ui, Icon::UploadFile, tr("Export a plan of the map…", "Экспорт плана карты…"), "", true) {
                    actions.push(Action::ExportPlan);
                }
                if menu_item(ui, Icon::People, tr("Multiplayer…", "Совместная правка…"), "", true) {
                    actions.push(Action::Multiplayer);
                }
                ui.separator();
                if menu_item(ui, Icon::Settings, tr("Settings…", "Настройки…"), &key(Cmd::Settings), true) {
                    st.help_open = true;
                }
                ui.separator();
                if menu_item(ui, Icon::Close, tr("Close map", "Закрыть карту"), "", true) {
                    actions.push(Action::Close);
                }
                if menu_item(ui, Icon::Logout, tr("Quit", "Выход"), "", true) {
                    actions.push(Action::Quit);
                }
            });
            ui.menu_button(tr("Edit", "Правка"), |ui| {
                let undo = match ed.history.undo_label() {
                    Some(l) => format!("{} «{l}»", tr("Undo", "Отменить")),
                    None => tr("Undo", "Отменить").to_string(),
                };
                if menu_item(ui, Icon::Undo, &undo, &key(Cmd::Undo), can_undo) {
                    actions.push(Action::Undo);
                }
                if menu_item(ui, Icon::Redo, tr("Redo", "Повторить"), &key(Cmd::Redo), can_redo) {
                    actions.push(Action::Redo);
                }
                if menu_item(ui, Icon::History, tr("Edit history…", "История правок…"), "", true) {
                    st.history_open = true;
                }
                ui.separator();
                let any = ed.selected.is_some();
                if menu_item(ui, Icon::Cut, tr("Cut", "Вырезать"), &key(Cmd::Cut), any) {
                    actions.push(Action::Cut);
                }
                if menu_item(ui, Icon::Copy, tr("Copy", "Копировать"), &key(Cmd::Copy), any) {
                    actions.push(Action::Copy);
                }
                if menu_item(ui, Icon::Paste, tr("Paste", "Вставить"), &key(Cmd::Paste), ed.clip.is_some()) {
                    actions.push(Action::Paste);
                }
                if menu_item(ui, Icon::Duplicate, tr("Duplicate", "Дублировать"), &key(Cmd::Duplicate), any) {
                    actions.push(Action::Duplicate);
                }
                crate::ui_hammer::edit_menu(ui, &mut st.hammer, ed);
                ui.separator();
                if menu_item(ui, Icon::SelectAll, tr("Select all", "Выбрать всё"), &key(Cmd::SelectAll), true) {
                    actions.push(Action::SelectAll);
                }
                if menu_item(ui, Icon::Search, tr("Find in map…", "Поиск по карте…"), &key(Cmd::Find), true) {
                    st.find.show();
                }
                if menu_item(ui, Icon::Command, tr("Search for a command…", "Поиск команды…"), &key(Cmd::Commands), true) {
                    st.palette.show();
                }
                ui.separator();
                if menu_item(ui, Icon::Delete, tr("Delete", "Удалить"), &key(Cmd::Delete), ed.selected.is_some()) {
                    ed.delete_selected();
                }
                if menu_item(ui, Icon::Deselect, tr("Deselect", "Снять выделение"), "Esc", ed.selected.is_some()) {
                    ed.select(None);
                }
            });
            ui.menu_button(tr("View", "Вид"), |ui| {
                check(ui, &mut ed.show_grid, icons::labelled(Icon::Tiles, tr("Tile grid", "Сетка тайлов")));
                let icon = if ed.show_technical { Icon::Visible } else { Icon::Hidden };
                check(ui, &mut ed.show_technical, icons::labelled(icon, tr("What the game does not show", "То, чего не видно в игре")));
                check(ui, &mut ed.show_lanes, icons::labelled(Icon::Route, tr("AI lanes", "Полосы ИИ")));
                check(ui, &mut ed.show_names, icons::labelled(Icon::Label, tr("Names of stops and start points", "Названия остановок и точек старта")));
                crate::ui_contours::view_menu(ui, &mut ed.contours);
                crate::ui_hammer::view_menu(ui, ed);
                ui.menu_button(icons::labelled(Icon::Layers, tr("Show", "Показывать")), |ui| {
                    // (what is hidden cannot be clicked either: handy in a dense town)
                    for (i, name, icon) in [(0, tr("Trees", "Деревья"), Icon::Tree), (1, tr("Objects", "Объекты"), Icon::Building), (2, tr("Roads and splines", "Дороги и сплайны"), Icon::Road)] {
                        let mut on = !ed.hide[i];
                        if check(ui, &mut on, icons::labelled(icon, name)).changed() {
                            ed.hide[i] = !on;
                        }
                    }
                });
                crate::ui_geo::view_menu(ui, &mut st.geo);
                ui.separator();
                check(ui, &mut st.minimap.open, icons::labelled(Icon::Map, &format!("{}{}", tr("Overview map", "Обзорная карта"), crate::controls::key_hint(Cmd::Overview))));
                check(ui, &mut st.assets.open, icons::labelled(Icon::Assets, &format!("{}{}", tr("Assets", "Ассеты"), crate::controls::key_hint(Cmd::Assets))));
                if menu_item(ui, Icon::Bookmark, tr("Saved views…", "Сохранённые виды…"), "Ctrl+1…9", true) {
                    st.views.open = !st.views.open;
                }
                if menu_item(ui, Icon::Focus, tr("Go to selection", "К выделенному"), &key(Cmd::Focus), ed.selected.is_some()) {
                    actions.push(Action::FocusSelection);
                }
                if menu_item(ui, Icon::Camera, tr("Save a picture of the view", "Сохранить картинку вида"), &key(Cmd::Picture), true) {
                    actions.push(Action::ViewPicture);
                }
                // (the windows come back where they were left; this is the way out for one
                // left somewhere awkward)
                if menu_item(ui, Icon::Restart, tr("Put the windows back in their first places", "Вернуть окна на исходные места"), "", true) {
                    ui.ctx().memory_mut(|m| m.reset_areas());
                }
                ui.separator();
                ui.menu_button(icons::labelled(Icon::Sun, tr("Time of day", "Время суток")), |ui| {
                    if radio(ui, st.daytime.is_none(), tr("Plain day (as the game by day)", "Обычный день (как в игре днём)")).clicked() {
                        st.daytime = None;
                        st.time_flows = false;
                    }
                    if radio(ui, st.daytime.is_some(), tr("At an hour", "В заданный час")).clicked() && st.daytime.is_none() {
                        st.daytime = Some(18.0);
                    }
                    // (the clock is offered in both modes: in Plain day there is no hour to run
                    // from, so ticking it starts one at noon - a checkbox that did nothing
                    // would be a trap)
                    let label = if st.daytime.is_none() {
                        tr("Let time run (starts the clock at 12:00)", "Пусть время идёт (часы с 12:00)")
                    } else {
                        tr("Let time run", "Пусть время идёт")
                    };
                    let changed = check(ui, &mut st.time_flows, label)
                        .on_hover_text(tr("The hour moves on while the editor is running, and the lamps of the shops and streets come on at dusk; ticking this in Plain day starts the clock at noon", "Час идёт, пока работает редактор, и на закате загораются лампы витрин и улиц; если включить это в обычном дне, часы начнут идти с полудня"))
                        .changed();
                    if changed {
                        let_time_run(st, st.time_flows);
                    }
                    // (the speeds are for testing: the multiplier runs both clocks - the sun's
                    // day while the clock flows, and the lamps' programs - at 1x as before, so
                    // the normal case is untouched)
                    ui.separator();
                    ui.label(RichText::new(tr("Speed, for testing (the sun and the lamps' cycle)", "Скорость, для проверки (солнце и цикл светофоров)")).small().color(pal().text_dim));
                    ui.horizontal(|ui| {
                        for speed in crate::render::daylight::SPEEDS {
                            let hint = match speed as u32 {
                                1 => tr("Normal: a minute of the map a second", "Обычная: минута карты в секунду"),
                                5 => tr("Five times as fast: an 82 s cycle of the lamps in 16 s", "В пять раз быстрее: цикл светофоров 82 с за 16 с"),
                                _ => tr("An hour of the map a second, the lamps' cycle in a second or two", "Час карты в секунду, цикл светофоров за секунду-две"),
                            };
                            if radio(ui, (st.time_speed - speed).abs() < f32::EPSILON, format!("{}x", speed as u32)).on_hover_text(hint).clicked() {
                                st.time_speed = speed;
                            }
                        }
                    });
                    if let Some(mut h) = st.daytime {
                        let r = ui.add(egui::Slider::new(&mut h, 0.0..=24.0).step_by(0.25).custom_formatter(|v, _| crate::render::daylight::clock_text(v as f32)));
                        r.on_hover_text(tr("Where the sun stands then, today, at the map's place (Map > Calendar and place); by night the moon", "Где тогда стоит солнце, сегодня, в месте карты (Карта > Календарь и место); ночью луна"));
                        st.daytime = Some(h);
                    }
                });
                ui.menu_button(icons::labelled(Icon::Season, tr("Season", "Время года")), |ui| {
                    // (the texture folders OMSI keeps for them)
                    let seasons: [(Option<&'static str>, &str); 6] = [
                        (None, tr("Summer", "Лето")),
                        (Some("SummerDry"), tr("Dry summer", "Сухое лето")),
                        (Some("Spring"), tr("Spring", "Весна")),
                        (Some("Fall"), tr("Autumn", "Осень")),
                        (Some("Winter"), tr("Winter", "Зима")),
                        (Some("WinterSnow"), tr("Snow", "Снег")),
                    ];
                    for (f, name) in seasons {
                        if radio(ui, st.season == f, name).clicked() && st.season != f {
                            actions.push(Action::SetSeason(f));
                        }
                    }
                });
                ui.separator();
                lang_menu(ui, actions);
                ui.menu_button(icons::labelled(Icon::Video, tr("Camera", "Камера")), |ui| {
                    let unity = prefs.camera != "map";
                    if radio(ui, unity, tr("Unity: right button looks round and W A S D fly, middle pans, Alt orbits", "Unity: правая кнопка оглядывает и W A S D летят, средняя двигает, Alt вращает")).clicked() {
                        actions.push(Action::SetCamera("fly".into()));
                    }
                    if radio(ui, !unity, tr("Map editor: right button looks round and W A S D fly (Q down, E up), middle pans, the wheel zooms to the cursor, drag moves the map", "Редактор карт: правая кнопка оглядывает и W A S D летят (Q вниз, E вверх), средняя двигает, колесо приближает к курсору, перетаскивание двигает карту")).clicked() {
                        actions.push(Action::SetCamera("map".into()));
                    }
                });
                ui.menu_button(icons::labelled(Icon::Keyboard, tr("Keys of other programs", "Клавиши других программ")), |ui| {
                    let mut on = prefs.omsi_controls;
                    if check(ui, &mut on, tr("OMSI 2's editor: mouse and keys", "Редактор OMSI 2: мышь и клавиши")).on_hover_text(format!("{}

{}", tr("Off by default. The middle button turns the view, the right button held and moved up and down zooms, a right click on the ground goes there (Shift + right click: the menu), the arrows move the camera, the wheel zooms", "Выключено по умолчанию. Средняя кнопка вращает вид, правая кнопка с движением вверх-вниз приближает, правый клик по земле переходит туда (Shift + правый клик: меню), стрелки двигают камеру, колесо приближает"), tr("Its keys too: G moves the selection, R turns it, N makes a new object, Enter confirms, Del deletes, the tile grid is on Shift+G", "И его клавиши: G двигает выделенное, R поворачивает, N создаёт объект, Enter подтверждает, Del удаляет, сетка тайлов на Shift+G"))).clicked() {
                        actions.push(Action::SetOmsiControls(on));
                    }
                    let mut alt = prefs.alt_view;
                    if check(ui, &mut alt, tr("OMSI 2: alternate view control", "OMSI 2: другое управление видом")).on_hover_text(tr("Right button held and moved turns the view. Shift and the right button held and moved zooms. Off: the right button is as chosen under Camera", "Правая кнопка с движением поворачивает вид. Shift и правая кнопка с движением приближают. Выключено: правая кнопка как выбрано в «Камера»")).clicked() {
                        actions.push(Action::SetAltView(alt));
                    }
                    let mut b = crate::controls::Preset::of(&prefs.keys_set, prefs.omsi_controls) == crate::controls::Preset::Blender;
                    if check(ui, &mut b, tr("Blender's keys", "Клавиши Blender")).on_hover_text(tr("G moves the selection, Shift+S scales it, X deletes, Tab edits the mesh, Shift+A adds an object, Shift+D duplicates, F3 searches, Numpad 7 looks straight down. W A S D and Q E move the camera as they always do; the mouse as openMapper's own", "G двигает выделенное, Shift+S масштабирует, X удаляет, Tab правит меш, Shift+A добавляет объект, Shift+D дублирует, F3 ищет, Num 7 смотрит сверху. W A S D и Q E двигают камеру, как всегда; мышь как у openMapper")).clicked() {
                        actions.push(Action::SetKeySet(if b { crate::controls::Preset::Blender } else { crate::controls::Preset::Mapper }));
                    }
                });
                ui.separator();
                let streaming = prefs.tile_streaming == Some(true);
                let mut all_at_once = !streaming;
                if check(ui, &mut all_at_once, icons::labelled(Icon::Layers, tr("Load all tiles at once", "Загружать все тайлы сразу"))).on_hover_text(tr("Off: only the tiles round the camera are loaded, as in OMSI 2's editor, and more load as you go there", "Выключено: загружаются только тайлы вокруг камеры, как в редакторе OMSI 2, остальные подгружаются, когда вы туда доходите")).clicked() {
                    actions.push(Action::SetTileStreaming(!all_at_once));
                }
                ui.menu_button(icons::labelled(Icon::Tiles, tr("Tiles loaded at once", "Тайлов загружено сразу")), |ui| {
                    let now = if prefs.stream_tiles == 0 { 100 } else { prefs.stream_tiles };
                    for (n, hint) in [(9u32, tr("about 500 m round the camera", "около 500 м вокруг камеры")), (25, tr("about 850 m", "около 850 м")), (49, tr("about 1.2 km", "около 1,2 км")), (100, tr("about 1.7 km (the usual)", "около 1,7 км (обычно)")), (225, tr("about 2.5 km", "около 2,5 км"))] {
                        if radio(ui, streaming && now == n, format!("{n}  ·  {hint}")).clicked() {
                            actions.push(Action::SetStreamTiles(n));
                        }
                    }
                    ui.label(RichText::new(tr("A big or very detailed map is lighter with fewer tiles: the others load as you go there", "Большая или очень детальная карта идёт легче с меньшим числом тайлов: остальные загружаются, когда вы туда доходите")).small().color(pal().text_dim));
                });
                ui.menu_button(icons::labelled(Icon::Memory, tr("Graphics API", "Графический API")), |ui| {
                    let now = crate::gpu::Api::of(&prefs.graphics_api);
                    for a in crate::gpu::Api::ALL.into_iter().filter(|a| a.here()) {
                        let name = if a == crate::gpu::Api::Auto { tr("Automatic", "Автоматически") } else { a.label() };
                        if radio(ui, now == a, name).clicked() && now != a {
                            actions.push(Action::SetGraphicsApi(a));
                        }
                    }
                    ui.label(RichText::new(tr("DirectX 12 is the usual choice on Windows; if the chosen API cannot start, openMapper falls back to the automatic one. Takes effect after a restart (OPENMAPPER_BACKEND=dx12 for one run).", "DirectX 12 обычно лучший выбор на Windows; если выбранный API не запустится, openMapper вернётся к автоматическому. Применяется после перезапуска (OPENMAPPER_BACKEND=dx12 на один запуск).")).small().color(pal().text_dim));
                });
                ui.menu_button(icons::labelled(Icon::Quality, tr("Graphics quality", "Качество графики")), |ui| {
                    let now = crate::render::quality::Quality::from_code(&prefs.graphics);
                    for q in crate::render::quality::Quality::ALL {
                        if radio(ui, now == q, q.label()).clicked() {
                            actions.push(Action::SetGraphics(q));
                        }
                    }
                });
            });
            ui.menu_button(tr("Tools", "Инструменты"), |ui| {
                menu_caption(ui, tr("Tools (the left bar)", "Инструменты (левая панель)"));
                for t in Tool::ALL {
                    if ui.add(egui::Button::new(icons::labelled(t.icon(), t.label())).shortcut_text(crate::controls::key_text(tool_cmd(t))).selected(ed.tool == t)).clicked() {
                        ed.set_tool(t);
                    }
                }
                // (the ruler and the knife work beside any tool: they left the status bar for here
                // and the toolbar)
                if ui.add(egui::Button::new(icons::labelled(Icon::Straighten, tr("Ruler", "Линейка"))).shortcut_text(key(Cmd::Ruler)).selected(ed.ruler.is_some())).on_hover_text(crate::ui_edit::ruler_help()).clicked() {
                    ed.toggle_ruler();
                }
                if ui.add(egui::Button::new(icons::labelled(Icon::Cut, tr("Knife: cut roads", "Нож: разрезать дороги"))).shortcut_text(key(Cmd::Knife)).selected(ed.cutting)).on_hover_text(crate::ui_edit::knife_help()).clicked() {
                    ed.toggle_cutting();
                }
                ui.separator();
                menu_caption(ui, tr("Presets", "Пресеты"));
                if menu_item(ui, Icon::Inventory, tr("Toolbox of presets…", "Набор пресетов…"), "", true) {
                    st.groups.open = true;
                }
                if menu_item(ui, Icon::Inventory, tr("Save the selection as a preset…", "Сохранить выделенное как пресет…"), "", ed.selected.is_some()) {
                    actions.push(Action::SavedGroups);
                }
                ui.separator();
                menu_caption(ui, tr("Editors", "Редакторы"));
                if menu_item(ui, Icon::Road, tr("Road types and junctions…", "Типы дорог и перекрёстки…"), "", true) {
                    actions.push(Action::RoadTypes);
                }
                if menu_item(ui, Icon::Profile, tr("Spline editor…", "Редактор сплайнов…"), "", true) {
                    actions.push(Action::SplineEditor(None));
                }
                if menu_item(ui, Icon::Junction, tr("Complex junction editor…", "Редактор сложных перекрёстков…"), "", true) {
                    actions.push(Action::ComplexJunctions);
                }
                if menu_item(ui, Icon::Crossing, tr("Paths through a junction object…", "Пути через объект перекрёстка…"), "", true) {
                    actions.push(Action::CrossingPaths);
                }
                if menu_item(ui, Icon::Texture, tr("PBR maps for a picture…", "PBR-карты для картинки…"), "", true) {
                    actions.push(Action::PbrMaker);
                }
                ui.separator();
                menu_caption(ui, tr("The top bar", "Верхняя панель"));
                // (this menu's commands put on the top bar or taken off it, a tick for each)
                ui.menu_button(icons::labelled(Icon::Tune, tr("Quick actions", "Быстрые действия")), |ui| {
                    ui.label(RichText::new(tr("Ticked: on the top bar", "С галочкой: на верхней панели")).small().color(pal().text_dim));
                    for c in crate::ui_palette::catalogue().iter().filter(|c| c.cat == crate::ui_palette::Cat::Tools) {
                        let mut on = st.quick.contains(c.id);
                        if check(ui, &mut on, icons::labelled(c.icon, &super::quick_bar::short_name(c))).changed() {
                            if on {
                                st.quick.add(c.id, None);
                            } else {
                                st.quick.remove_command(c.id);
                            }
                        }
                    }
                    ui.separator();
                    if menu_item(ui, Icon::Tune, tr("Customize the bar…", "Настроить панель…"), "", true) {
                        st.quick_edit.open = true;
                        ui.close();
                    }
                });
            });
            ui.menu_button(tr("Map", "Карта"), |ui| {
                menu_caption(ui, tr("From the real world", "Из реального мира"));
                if menu_item(ui, Icon::Satellite, tr("Real place: satellite, terrain, OSM…", "Реальное место: спутник, рельеф, OSM…"), &key(Cmd::Imagery), true) {
                    actions.push(Action::Geo);
                }
                if menu_item(ui, Icon::Terrain, tr("Import LiDAR…", "Импорт LiDAR…"), "", true) {
                    st.lidar.open = true;
                }
                if menu_item(ui, Icon::Gps, tr("GPS tracks to trace…", "GPS-треки для обводки…"), "", true) {
                    actions.push(Action::Trace);
                }
                if menu_item(ui, Icon::Merge, tr("Tiles from another map…", "Тайлы из другой карты…"), "", true) {
                    actions.push(Action::MergeTiles);
                }
                ui.separator();
                menu_caption(ui, tr("This map", "Эта карта"));
                if menu_item(ui, Icon::Tune, tr("Map settings…", "Настройки карты…"), "", true) {
                    actions.push(Action::MapSettings);
                }
                if menu_item(ui, Icon::Calendar, tr("Calendar and place…", "Календарь и место…"), "", true) {
                    actions.push(Action::Calendar);
                }
                if menu_item(ui, Icon::Texture, tr("Ground textures…", "Текстуры земли…"), "", true) {
                    ed.set_tool(Tool::Paint);
                }
                if menu_item(ui, Icon::Flatten, tr("Flatten the terrain (roads follow)", "Убрать рельеф (дороги подстроятся)"), "", true) {
                    actions.push(Action::FlattenTerrain);
                }
                if menu_item(ui, Icon::Chrono, tr("Chrono scenarios…", "Хроно-сценарии…"), "", true) {
                    actions.push(Action::Chrono);
                }
                if menu_item(ui, Icon::Code, tr("Scripts…", "Скрипты…"), "", true) {
                    actions.push(Action::Scripts);
                }
                ui.separator();
                menu_caption(ui, tr("Check and fix", "Проверка и исправление"));
                if menu_item(ui, Icon::FactCheck, tr("Check map…", "Проверить карту…"), "", true) {
                    st.check.open = true;
                    st.check.issues = None;
                }
                if menu_item(ui, Icon::Road, tr("Road types from LiDAR…", "Типы дорог по LiDAR…"), "", true) {
                    st.lidar.suggest_open = true;
                }
                if menu_item(ui, Icon::Junction, tr("Make the junctions again", "Перестроить перекрёстки"), "", true) {
                    let n = ed.remake_all_junctions();
                    ed.toast(format!("{} {n}", tr("Junctions made again:", "Перекрёстков перестроено:")));
                }
                ui.separator();
                menu_caption(ui, tr("Drive it", "Проехать"));
                if menu_item(ui, Icon::Play, tr("Test drive in openOMSI", "Тест-драйв в openOMSI"), &key(Cmd::TestDrive), game_found) {
                    actions.push(Action::Play);
                }
                play_here_items(ui, game_found, actions);
                if menu_item(ui, Icon::Play, tr("Test drive in OMSI 2 (the original)…", "Тест-драйв в оригинальном OMSI 2…"), "", true) {
                    actions.push(Action::PlayOriginal);
                }
                if menu_item(ui, Icon::Verified, tr("Check in openOMSI…", "Проверка в openOMSI…"), "", game_found) {
                    actions.push(Action::GameCheck);
                }
            });
            ui.menu_button(tr("Transit", "Транспорт"), |ui| {
                menu_caption(ui, tr("Passengers", "Пассажиры"));
                if menu_item(ui, Icon::Bus, tr("Lines and timetable…", "Линии и расписание…"), &key(Cmd::Lines), true) {
                    actions.push(Action::Timetable);
                }
                if menu_item(ui, Icon::Bus, tr("Import GTFS (stops, lines, timetable)…", "Импорт GTFS (остановки, линии, расписание)…"), "", true) {
                    actions.push(Action::Gtfs);
                }
                if menu_item(ui, Icon::Signpost, tr("Depot files (destinations)…", "Файлы депо (конечные)…"), "", true) {
                    actions.push(Action::Depots);
                }
                ui.separator();
                menu_caption(ui, tr("On the road", "На дороге"));
                if menu_item(ui, Icon::Car, tr("Traffic and AI…", "Трафик и ИИ…"), &key(Cmd::Traffic), true) {
                    actions.push(Action::Traffic);
                }
                if menu_item(ui, Icon::Traffic, tr("Signal routes…", "Маршруты сигналов…"), "", true) {
                    actions.push(Action::SignalRoutes);
                }
                if menu_item(ui, Icon::Cable, tr("Trolleybus wire…", "Контактная сеть троллейбуса…"), "", true) {
                    actions.push(Action::Trolley);
                }
            });
            ui.menu_button(tr("Help", "Справка"), |ui| {
                if menu_item(ui, Icon::School, tr("Getting started", "С чего начать"), "", true) {
                    actions.push(Action::Guide);
                }
                if menu_item(ui, Icon::Keyboard, tr("Controls", "Управление"), "", true) {
                    st.help_open = true;
                    st.settings_tab = 3;
                }
                if menu_item(ui, Icon::Update, tr("Updates…", "Обновления…"), "", true) {
                    actions.push(Action::Updates);
                }
                if menu_item(ui, Icon::Info, tr("About openMapper", "О программе"), "", true) {
                    st.about_open = true;
                }
            });
        });
    });
}

/// The top bar: the Quick Actions the user chose (`quick_bar`; at first the buttons it
/// always had), the map's name and the command search.
pub(super) fn toolbar(root: &mut egui::Ui, st: &mut UiState, ed: &mut Editor, can_undo: bool, can_redo: bool, game_found: bool, actions: &mut Vec<Action>) {
    egui::Panel::top("toolbar").frame(Frame::new().fill(pal().panel).inner_margin(Margin::symmetric(6, 3)).stroke(Stroke::new(1.0, pal().border))).show(root, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            super::quick_bar::quick_bar(ui, st, ed, super::quick_bar::BarFacts { can_undo, can_redo, game_found }, actions);
        });
    });
}

/// What looks like a search field in the toolbar and opens the command search: Ctrl+K is
/// quicker than the menus, but nobody finds a key they were not shown.
pub(super) fn search_box(ui: &mut egui::Ui, key: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(190.0, 24.0), Sense::click());
    let p = ui.painter();
    let edge = if resp.hovered() { pal().widget_stroke_hover } else { pal().widget_stroke };
    p.rect(rect, CornerRadius::same(4), pal().field, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    icons::paint(p, Icon::Search, rect.left_center() + Vec2::new(13.0, 0.0), 16.0, pal().text_dim);
    p.text(rect.left_center() + Vec2::new(26.0, 0.0), egui::Align2::LEFT_CENTER, tr("Search commands", "Поиск команд"), egui::FontId::proportional(12.5), pal().text_dim);
    p.text(rect.right_center() - Vec2::new(8.0, 0.0), egui::Align2::RIGHT_CENTER, key, egui::FontId::proportional(11.0), pal().text_off);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tr("Every command of the menus by its name", "Любая команда из меню по её названию"))
}

/// The command that picks a tool, for the key it is on.
pub(super) fn tool_cmd(t: Tool) -> crate::controls::Cmd {
    use crate::controls::Cmd;
    match t {
        Tool::Select => Cmd::ToolSelect,
        Tool::Roads => Cmd::ToolRoads,
        Tool::Objects => Cmd::ToolObjects,
        Tool::Logic => Cmd::ToolLogic,
        Tool::Terrain => Cmd::ToolTerrain,
        Tool::Paint => Cmd::ToolPaint,
        Tool::Traffic => Cmd::ToolTraffic,
        Tool::Tiles => Cmd::ToolTiles,
    }
}

/// Test drives from somewhere else than the first start point (Map menu, and a right-click
/// on Test drive).
pub(super) fn play_here_items(ui: &mut egui::Ui, game_found: bool, actions: &mut Vec<Action>) {
    if menu_item(ui, Icon::Flag, tr("Test drive from the start point nearest the view", "Тест-драйв с ближайшей к виду точки старта"), "Shift+F5", game_found) {
        actions.push(Action::PlayHere(false));
    }
    if menu_item(ui, Icon::Visible, tr("See this view in openOMSI", "Посмотреть этот вид в openOMSI"), "", game_found) {
        actions.push(Action::PlayHere(true));
    }
}

pub(super) fn status_bar(root: &mut egui::Ui, help_line: Option<String>, st: &mut UiState, ed: &mut Editor, status: &Status) {
    ed.toasts.retain(|t| t.at.elapsed().as_secs_f32() < 8.0);
    egui::Panel::bottom("status").exact_size(24.0).frame(Frame::new().fill(pal().bar).inner_margin(Margin::symmetric(8, 3))).show(root, |ui| {
        ui.horizontal(|ui| {
            // the help of what the mouse is over, else the newest message, else the tool's
            let (text, color) = match (ed.toasts.last(), help_line) {
                (_, Some(h)) => (h, pal().text),
                (Some(t), None) => (t.text.clone(), if t.error { pal().error } else { pal().ok }),
                // (with nothing to say, where more is to be found: chosen below by the room left)
                (None, None) => (String::new(), pal().text_dim),
            };
            // (the tool's own hint first: what the mouse does now is what a newcomer asks)
            let idle = [
                if ed.doc.is_some() { ed.tool.hint() } else { "" },
                tr("Right-click the view for what can be done there; Search commands finds the rest", "Правый клик по виду: что можно сделать там; «Поиск команд» найдёт остальное"),
                tr("Right-click the view: its menu", "Правый клик по виду: его меню"),
            ];
            // (the facts on the right first; the help gets what is left, cut short)
            // The bar scales with the window: what does not fit goes in this order, the tile
            // numbers' details and counts first, then the cursor, and the switches fold into a
            // "..." menu (ui_edit::snap_controls) rather than vanishing one by one.
            let sep = ui.spacing().item_spacing.x * 2.0 + 6.0;
            let small_w = |ui: &egui::Ui, t: &str, mono: bool| {
                let mut rt = RichText::new(t).small();
                if mono {
                    rt = rt.monospace();
                }
                egui::WidgetText::from(rt).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button).size().x + sep
            };
            let counts = ed.doc.as_ref().map(|doc| {
                let objects: usize = doc.tiles.values().map(|t| t.tile.objects.len()).sum();
                let splines: usize = doc.tiles.values().map(|t| t.tile.splines.len()).sum();
                format!("{} {} · {} {} · {} {}", doc.tiles.len(), tr("tiles", "тайлов"), splines, tr("splines", "сплайнов"), objects, tr("objects", "объектов"))
            });
            let cursor = status.cursor.map(|c| {
                let t = crate::doc::tile_of(c.truncate());
                format!("X {:>8.1}   Y {:>8.1}   Z {:>6.1}   {} {},{}", c.x, c.y, c.z, tr("tile", "тайл"), t.0, t.1)
            });
            let readout = ed.drag_readout();
            // (the view's clock, from the hour the sun is lit at: in Plain day there is no
            // hour to show, so the readout says "day" rather than a number that never moves)
            let clock = match st.daytime {
                Some(h) => crate::render::daylight::clock_text(h),
                None => tr("day", "день").to_string(),
            };
            // (the speed is shown with either: in Plain day it still runs the lamps' cycle)
            let clock = if st.time_speed > 1.0 { format!("{clock}  {}x", st.time_speed as u32) } else { clock };
            let clock_tip = if st.daytime.is_none() {
                tr("Plain day: the sun stands where the game has it by day. Click to start the clock at 12:00", "Обычный день: солнце стоит там, где оно днём в игре. Клик: часы начнут идти с 12:00")
            } else if st.time_flows {
                tr("The view's clock, running. Click to stop it (the hour stays where it is)", "Часы вида идут. Клик: остановить (час остаётся на месте)")
            } else {
                tr("The view's clock, stopped. Click to let it run", "Часы вида стоят. Клик: пусть идут")
            };
            let loading = (status.loading > 0).then(|| format!("{} {}", tr("loading", "загрузка"), status.loading));
            let w_clock = small_w(ui, &clock, true) + 24.0;
            let w_gpu = small_w(ui, &status.gpu, false);
            let w_loading = loading.as_deref().map(|t| small_w(ui, t, false) + 24.0).unwrap_or(0.0);
            let w_counts = counts.as_deref().map(|t| small_w(ui, t, false)).unwrap_or(0.0);
            let w_cursor = cursor.as_deref().map(|t| small_w(ui, t, true)).unwrap_or(0.0);
            let w_readout = readout.as_deref().map(|t| small_w(ui, t, false)).unwrap_or(0.0);
            let w_snap = if ed.doc.is_some() { crate::ui_edit::snap_controls_width(ui) + sep } else { 0.0 };
            // (the help line keeps room to be read)
            let budget = (ui.available_width() - 140.0).max(0.0);
            let mut left = budget - w_loading - w_readout - w_clock;
            let take = |w: f32, left: &mut f32| {
                if w > 0.0 && *left - w >= 0.0 {
                    *left -= w;
                    true
                } else {
                    false
                }
            };
            // (what matters most for editing is kept longest: the switches, whole if they fit,
            // else they take all the room and the other facts are left out)
            let show_snap_full = take(w_snap, &mut left);
            let (show_cursor, show_counts, show_gpu) = if show_snap_full { (take(w_cursor, &mut left), take(w_counts, &mut left), take(w_gpu, &mut left)) } else { (false, false, false) };
            let snap_room = if show_snap_full { w_snap } else { left.max(120.0) };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // (the clock is both the readout and the button: a click starts or stops the
                // hour the sun is lit at, as View > Time of day's "let time run")
                let c = if st.time_flows { pal().accent } else { pal().text_dim };
                let r = ui.add(egui::Button::new(RichText::new(&clock).small().monospace().color(c)).frame(false)).on_hover_text(clock_tip);
                if r.clicked() {
                    let_time_run(st, !st.time_flows);
                }
                ui.separator();
                crate::ui_contours::status(ui, ed, status.cursor);
                crate::ui_hammer::status(ui, ed);
                if show_gpu {
                    ui.label(RichText::new(&status.gpu).small().color(pal().text_dim));
                    ui.separator();
                }
                if let Some(t) = &loading {
                    ui.label(RichText::new(t).small().color(pal().text_dim));
                    ui.spinner();
                    ui.separator();
                }
                if let (true, Some(t)) = (show_counts, &counts) {
                    ui.label(RichText::new(t).small().color(pal().text_dim));
                    ui.separator();
                }
                if let Some(r) = readout {
                    ui.label(RichText::new(r).small().strong().color(pal().accent));
                    ui.separator();
                }
                if let (true, Some(t)) = (show_cursor, &cursor) {
                    ui.label(RichText::new(t).small().monospace().color(pal().text_dim));
                }
                if ed.doc.is_some() {
                    ui.separator();
                    crate::ui_edit::snap_controls(ui, ed, snap_room - sep);
                }
                ui.separator();
                // (an id of its own: the facts before it come and go - the loading spinner, the
                // counts - and its own changed with how many there were, so egui warned of it
                // changing between passes)
                ui.scope_builder(egui::UiBuilder::new().id(egui::Id::new("status help")).layout(Layout::left_to_right(Align::Center)), |ui| {
                    // (an idle hint is said whole or in short, never cut off; help and messages
                    // are cut short and shown whole under the mouse)
                    let text = if text.is_empty() { idle.iter().find(|t| !t.is_empty() && small_w(ui, t, false) - sep <= ui.available_width()).map(|t| t.to_string()).unwrap_or_default() } else { text };
                    if !text.is_empty() {
                        let r = ui.add(egui::Label::new(RichText::new(&text).small().color(color)).truncate());
                        r.on_hover_text(&text);
                    }
                });
            });
        });
    });
}

/// A small grey heading over a group of a menu's items.
fn menu_caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).small().color(crate::theme::pal().text_dim));
}
