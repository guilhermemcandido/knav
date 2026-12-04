//! Input handling, one module per family of screens. `dispatch` routes an event to the
//! right one, which changes the `State` or ends the session.

mod command;
mod custom;
pub(crate) use custom::{hints as custom_hints, problems as custom_problems};
mod edit;
mod history;
pub(crate) use history::changes as history_changes;
mod extensions;
mod inspect;
mod list;
pub(crate) use list::{peek_selected_manifest, selected_manifest};
mod operate;
mod overview_popups;
mod details;
mod permissions;
mod pickers;
mod notifications;
mod problems;
pub(super) use problems::matching as problems_matching;
mod related;
mod settings;
mod sidebar;
mod themes;

use crate::ops::NoticeTone;
use super::derive::Derived;
use super::*;

/// One key typed into a search box: Esc clears and leaves, Enter keeps and leaves, the
/// rest edits. `true` when the text changed, so the caller can reset its selection.
/// Copies `text` to the clipboard and says so in a toast.
pub(super) fn copy_to_clipboard(text: &str) {
    match clipboard::copy(text) {
        Ok(how) => ui::show_toast(format!("Copied{}", clipboard::how_note(how)), true),
        Err(e) => ui::refuse(format!("{e:#}")),
    }
}

pub(super) fn edit_line(code: KeyCode, text: &mut String, editing: &mut bool) -> bool {
    match code {
        KeyCode::Esc => {
            *editing = false;
            !std::mem::take(text).is_empty()
        }
        KeyCode::Enter => {
            *editing = false;
            false
        }
        KeyCode::Backspace => text.pop().is_some(),
        KeyCode::Char(c) => {
            text.push(c);
            true
        }
        _ => false,
    }
}

/// What a handler may read besides the state it changes.
pub(super) struct Cx<'a> {
    pub terminal: &'a mut ratatui::DefaultTerminal,
    pub catalog: &'a mut Catalog,
    pub registry: &'a crate::extensions::Registry,
    pub pod_store: &'a k8s::PodKept,
    pub dep_store: &'a k8s::DeploymentKept,
    pub client: &'a Client,
    pub config: &'a Config,
    pub active_context: &'a str,
    /// The screen area of the last frame.
    pub frame_area: Rect,
    pub row_count: usize,
    pub d: &'a Derived,
}

/// The log view of one container, opened over `back`.
pub(super) fn logs_mode(cx: &Cx, namespace: &str, pod: &str, container: &str, previous: bool, back: Mode) -> Mode {
    let (rx, handle) = k8s::stream_logs(cx.client.clone(), namespace.to_string(), pod.to_string(), container.to_string(), previous);
    let suffix = if previous { " (previous)" } else { "" };
    Mode::Logs {
        title: format!("{namespace}/{pod}/{container}{suffix}"),
        lines: Vec::new(),
        scroll: 0,
        follow: true,
        timestamp_format: cx.config.logs.timestamp_format,
        order: cx.config.logs.order,
        rx,
        handles: vec![crate::app::mode::AbortOnDrop(handle)],
        filter: String::new(),
        filter_editing: false,
        back: Box::new(back),
    }
}

/// Opens a shell in a container inside knav, over whatever screen is up now.
pub(super) fn open_shell(st: &mut State, cx: &Cx, namespace: &str, pod: &str, container: &str) {
    if st.refuse_if_read_only() {
        return;
    }
    let inner = ui::shell_inner(cx.frame_area);
    let back = std::mem::replace(&mut st.mode, Mode::List);
    st.mode = match shell::ShellSession::exec(cx.active_context, namespace, pod, container, inner.height, inner.width) {
        Ok(session) => Mode::Shell { title: format!("{namespace}/{pod}/{container}"), session: Box::new(session), back: Box::new(back) },
        Err(e) => Mode::Notice { text: format!("{e:#}"), tone: NoticeTone::Failed, back: Box::new(back) },
    };
}

/// Asks before adding a debug container beside `container` of the pod in `manifest`,
/// since it stays in the pod.
pub(super) fn ask_debug(st: &mut State, manifest: &serde_yaml::Value, container: &str) {
    if st.refuse_if_read_only() {
        return;
    }
    let containers = manifest.get("spec").and_then(|s| s.get("containers")).and_then(|c| c.as_sequence());
    let index = containers.and_then(|c| c.iter().position(|c| c.get("name").and_then(|n| n.as_str()) == Some(container))).unwrap_or(0);
    let Some(target) = crate::ops::actions::Target::from_manifest(manifest) else { return };
    let action = crate::ops::actions::Action::Debug(index);
    let targets = vec![target];
    if let Some(spec) = crate::ops::actions::confirm_spec(action, &targets) {
        let back = std::mem::replace(&mut st.mode, Mode::List);
        st.mode = Mode::Confirm { spec, targets, action, yes: true, back: Box::new(back) };
    }
}

/// Opens a shell in a new debug container beside container `index` of `target`.
pub(super) fn open_debug(st: &mut State, cx: &Cx, target: &crate::ops::actions::Target, index: usize) {
    if st.refuse_if_read_only() {
        return;
    }
    let containers = target.manifest.get("spec").and_then(|s| s.get("containers"));
    let container = containers.and_then(|c| c.get(index)).and_then(|c| c.get("name")).and_then(|n| n.as_str()).unwrap_or_default().to_string();
    let namespace = target.namespace.clone().unwrap_or_default();
    let inner = ui::shell_inner(cx.frame_area);
    let back = std::mem::replace(&mut st.mode, Mode::List);
    st.mode = match shell::ShellSession::debug(cx.active_context, &namespace, &target.name, &container, &st.config.debug.image, inner.height, inner.width) {
        Ok(session) => Mode::Shell { title: format!("debug {namespace}/{}/{container}", target.name), session: Box::new(session), back: Box::new(back) },
        Err(e) => Mode::Notice { text: format!("{e:#}"), tone: NoticeTone::Failed, back: Box::new(back) },
    };
}

pub(super) fn dispatch(event: Event, st: &mut State, cx: &mut Cx) -> Result<Option<SessionEnd>> {
    if let Event::Mouse(mouse) = &event
        && !matches!(st.mode, Mode::Shell { .. })
        && st.drag_favorite.is_none()
        && st.pressed_favorite.is_none()
        && st.home_lift.is_none()
        && st.pressed_lift.is_none()
        && select_with_mouse(mouse, st)
    {
        // Dragged past a pane's edge, the pane scrolls to take in more.
        if let Some((pane, step)) = ui::selection_edge() {
            scroll_for_selection(st, cx.frame_area, pane, step);
        }
        return Ok(None);
    }
    let screen = std::mem::discriminant(&st.mode);
    let end = route(event, st, cx);
    // A popup table starts at its first column each time the screen changes.
    if std::mem::discriminant(&st.mode) != screen {
        ui::set_popup_hscroll(0);
    }
    end
}

/// The text a selection covers in its pane, read from all of the pane's text so the
/// lines scrolled away are included.
fn pane_text(st: &State, range: ui::PaneRange) -> Option<String> {
    let (from, to) = (range.from, range.to);
    let from_lines = |lines: Vec<String>| ui::text_between(|i| lines.get(i).cloned(), from, to);
    match (range.pane, &st.mode) {
        (ui::Pane::Details, Mode::Details { sections, .. }) => from_lines(ui::details_text(sections, range.width)),
        (ui::Pane::Panel, _) => st.chrome.panel.as_ref().and_then(|p| from_lines(ui::details_text(&p.sections, range.width))),
        (ui::Pane::Yaml, Mode::Yaml { text, .. }) => from_lines(text.lines().map(String::from).collect()),
        (ui::Pane::Logs, Mode::Logs { lines, filter, order, timestamp_format, .. }) => ui::text_between(|id| ui::log_line_text(lines, filter, *order, *timestamp_format, id), from, to),
        (ui::Pane::Tree, Mode::Spec { items, state, leaf_values, .. }) => from_lines(ui::tree_text(items, state, leaf_values)),
        _ => None,
    }
}

/// Scrolls `pane` one line up (`step` -1) or down (1) under a selection.
fn scroll_for_selection(st: &mut State, frame_area: Rect, pane: ui::Pane, step: i8) {
    let moved = |scroll: usize, max: usize| if step < 0 { scroll.saturating_sub(1) } else { (scroll + 1).min(max) };
    match (pane, &mut st.mode) {
        (ui::Pane::Details, Mode::Details { sections, scroll, .. }) => *scroll = moved(*scroll, ui::details_max_scroll(sections, frame_area).0),
        (ui::Pane::Panel, _) => st.info_scroll = moved(st.info_scroll, usize::MAX),
        (ui::Pane::Yaml, Mode::Yaml { text, scroll, .. }) => *scroll = moved(*scroll, text.lines().count().saturating_sub(1)),
        (ui::Pane::Logs, Mode::Logs { lines, filter, order, timestamp_format, follow, scroll, .. }) => {
            if step < 0 {
                ui::logs_scroll_up(frame_area, lines, filter, *timestamp_format, *order, follow, scroll);
            } else {
                ui::logs_scroll_down(frame_area, lines, filter, *timestamp_format, *order, follow, scroll);
            }
        }
        (ui::Pane::Tree, Mode::Spec { state, .. }) => {
            if step < 0 {
                state.scroll_up(1);
            } else {
                state.scroll_down(1);
            }
        }
        _ => {}
    }
}

/// Dragging with the left button selects what is on screen and copies it on release.
/// True when the event was part of a drag, so nothing else should act on it.
fn select_with_mouse(mouse: &crossterm::event::MouseEvent, st: &State) -> bool {
    use crossterm::event::MouseButton::Left;
    match mouse.kind {
        MouseEventKind::Down(Left) => {
            ui::selection_start(mouse.column, mouse.row);
            false
        }
        MouseEventKind::Drag(Left) => ui::selection_drag(mouse.column, mouse.row),
        MouseEventKind::Up(Left) => match ui::selection_finish().and_then(|(shown, range)| range.and_then(|r| pane_text(st, r)).or((!shown.is_empty()).then_some(shown))) {
            Some(text) => {
                let lines = text.lines().count();
                match crate::ops::clipboard::copy(&text) {
                    Ok(_) => ui::show_toast(if lines > 1 { format!("Copied {lines} lines") } else { "Copied".to_string() }, true),
                    Err(e) => ui::refuse(format!("Copy failed: {e}")),
                }
                true
            }
            None => false,
        },
        _ => false,
    }
}

/// Whether the screen is a popup table whose columns can be scrolled sideways.
fn scrolls_sideways(mode: &Mode) -> bool {
    matches!(
        mode,
        Mode::Events { editing: false, .. } | Mode::Problems { editing: false, .. } | Mode::NodeDetail { editing: false, .. } | Mode::NamespacePick { editing: false, .. } | Mode::Containers { .. } | Mode::ResourcesDetail | Mode::Context { .. }
    )
}

fn route(event: Event, st: &mut State, cx: &mut Cx) -> Result<Option<SessionEnd>> {
    // A shell gets every key; only Ctrl-] is ours.
    if matches!(st.mode, Mode::Shell { .. }) {
        return inspect::handle(event, st, cx);
    }
    // Key bindings: the key pressed becomes the built-in key of its action, or is dropped
    // if that action moved elsewhere.
    let event = match event {
        Event::Key(key) => match crate::app::mode::screen_of(&st.mode, st.current_kind) {
            Some(screen) => match st.keymap.translate(screen, &key) {
                Some(translated) => Event::Key(translated),
                None => return Ok(None),
            },
            None => Event::Key(key),
        },
        other => other,
    };
    // `Q` quits from anywhere (`q` only goes back), except while text is being typed.
    if let Event::Key(key) = &event
        && key.code == KeyCode::Char('Q')
        && !key.modifiers.contains(KeyModifiers::CONTROL)
        && !owns_keys(&st.mode)
    {
        return Ok(Some(SessionEnd::Quit));
    }
    // `H` goes Home from anywhere, closing whatever is open.
    if let Event::Key(key) = &event
        && key.code == KeyCode::Char('H')
        && !key.modifiers.contains(KeyModifiers::CONTROL)
        && !owns_keys(&st.mode)
    {
        st.switch_kind(ResourceKind::Overview);
        st.mode = Mode::List;
        st.show_hints_panel = false;
        return Ok(None);
    }
    // While the help is open it takes the keys: `?`, `q` and Esc close it.
    if st.show_hints_panel {
        if let Event::Key(key) = &event
            && matches!(key.code, KeyCode::Char('?' | 'q') | KeyCode::Esc)
        {
            st.show_hints_panel = false;
        }
        return Ok(None);
    }
    // The sidebar comes first: `m`, Shift-Left, its own keys and clicks.
    if sidebar::handle(&event, st, cx) {
        return Ok(None);
    }
    // The info panel beside the list: Shift-Right hands it the keys, Shift-Left takes them back.
    if st.info_panel
        && matches!(st.mode, Mode::List)
        && st.current_kind != ResourceKind::Overview
        && cx.frame_area.width >= crate::ui::SIDE_PANEL_MIN_WIDTH
        && let Event::Key(key) = &event
    {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = usize::from(cx.frame_area.height.saturating_sub(8)).max(1);
        if key.code == KeyCode::Right && shift {
            st.info_focus = true;
            return Ok(None);
        }
        if st.info_focus {
            let handled = match key.code {
                KeyCode::Left if shift => {
                    st.info_focus = false;
                    true
                }
                KeyCode::Esc => {
                    st.info_focus = false;
                    true
                }
                // Enter opens the same summary full screen, where it was.
                KeyCode::Enter => {
                    if let Some(manifest) = selected_manifest(st, cx.d, &mut *cx.catalog, cx.client) {
                        let view = cx.catalog.view_for(&cx.config.extensions.enabled, &manifest);
                        let sections = k8s::details::details(&manifest, &cx.d.overview.events, crate::app::live_usage(cx.d.pod_usage.as_deref(), cx.d.usage.as_ref()), st.reveal, view);
                        st.mode = Mode::Details { manifest, sections, scroll: st.info_scroll, hscroll: st.info_hscroll, back: Box::new(Mode::List) };
                    }
                    true
                }
                KeyCode::Left | KeyCode::Char('h') => {
                    st.info_hscroll = st.info_hscroll.saturating_sub(6);
                    true
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    st.info_hscroll += 6;
                    true
                }
                KeyCode::Char('x') => {
                    st.reveal = !st.reveal;
                    true
                }
                KeyCode::Char('i') => {
                    st.info_panel = false;
                    st.info_focus = false;
                    true
                }
                KeyCode::Char('j') | KeyCode::Down => {
                    st.info_scroll += 1;
                    true
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    st.info_scroll = st.info_scroll.saturating_sub(1);
                    true
                }
                KeyCode::PageDown => {
                    st.info_scroll += page;
                    true
                }
                KeyCode::Char('f') if ctrl => {
                    st.info_scroll += page;
                    true
                }
                KeyCode::PageUp => {
                    st.info_scroll = st.info_scroll.saturating_sub(page);
                    true
                }
                KeyCode::Char('b') if ctrl => {
                    st.info_scroll = st.info_scroll.saturating_sub(page);
                    true
                }
                KeyCode::Char('d') if ctrl => {
                    st.info_scroll += (page / 2).max(1);
                    true
                }
                KeyCode::Char('u') if ctrl => {
                    st.info_scroll = st.info_scroll.saturating_sub((page / 2).max(1));
                    true
                }
                KeyCode::Char('g') | KeyCode::Home => {
                    st.info_scroll = 0;
                    true
                }
                KeyCode::Char('G') | KeyCode::End => {
                    st.info_scroll = usize::MAX / 2;
                    true
                }
                // Anything else (`:`, `?`, ...) works as usual.
                _ => false,
            };
            if handled {
                return Ok(None);
            }
        }
    }
    // Outside the list, Ctrl combinations are not their plain letters.
    if matches!(&event, Event::Key(key) if key.modifiers.contains(KeyModifiers::CONTROL)) && !matches!(st.mode, Mode::List | Mode::Settings { capture: Some(_), .. }) {
        return Ok(None);
    }
    // The arrows or a sideways swipe move a popup table's columns.
    if scrolls_sideways(&st.mode) {
        let step = match &event {
            Event::Key(key) if key.modifiers.is_empty() && key.code == KeyCode::Right => Some(true),
            Event::Key(key) if key.modifiers.is_empty() && key.code == KeyCode::Left => Some(false),
            Event::Mouse(mouse) => crate::app::nav::sideways(mouse),
            _ => None,
        };
        if let Some(right) = step {
            let now = ui::popup_hscroll();
            ui::set_popup_hscroll(if right { now + 1 } else { now.saturating_sub(1) });
            return Ok(None);
        }
    }
    // `s` and the digits sort a popup's table when one has focus.
    if matches!(&event, Event::Key(key) if popup_sort_key(&mut st.mode, key.code)) {
        return Ok(None);
    }
    // g/G/Home/End and paging, in whichever table has focus.
    if let Event::Key(key) = &event
        && !owns_keys(&st.mode)
    {
        let page = usize::from(cx.frame_area.height.saturating_sub(8)).max(1);
        if let Some((state, len)) = focused_table(st, cx)
            && jump_select(key, state, len, page)
        {
            return Ok(None);
        }
    }
    // These take every key, so the global keys below never fire in them.
    if matches!(st.mode, Mode::NamespacePick { .. } | Mode::Slots { .. } | Mode::Notice { .. }) {
        return pickers::handle(event, st, cx);
    }
    if let Event::Key(key) = &event
        && global_key(key.code, st, cx.active_context)?
    {
        return Ok(None);
    }
    match st.mode {
        Mode::List => list::handle(event, st, cx),
        Mode::Command { .. } | Mode::Search => command::handle(event, st, cx),
        Mode::NamespacePick { .. } | Mode::Slots { .. } | Mode::Notice { .. } | Mode::Context { .. } => pickers::handle(event, st, cx),
        Mode::Events { .. } | Mode::EventDetail { .. } | Mode::ResourcesDetail | Mode::ColumnDetail { .. } => overview_popups::handle(event, st, cx),
        Mode::Confirm { .. } | Mode::Working { .. } | Mode::Scale { .. } | Mode::Ports { .. } | Mode::OpenUrl { .. } => operate::handle(event, st, cx),
        Mode::EditReview { .. } => edit::handle(event, st, cx),
        Mode::Permissions { .. } => permissions::handle(event, st, cx),
        Mode::History { .. } => history::handle(event, st, cx),
        Mode::Problems { .. } => problems::handle(event, st, cx),
        Mode::Notifications { .. } => notifications::handle(event, st),
        Mode::ThemePicker { .. } => themes::handle(event, st, cx),
        Mode::Settings { .. } => settings::handle(event, st, cx),
        Mode::Extensions { .. } => extensions::handle(event, st, cx),
        Mode::Relations { .. } => related::handle(event, st, cx),
        Mode::Details { .. } => details::handle(event, st, cx),
        Mode::Spec { .. } | Mode::Yaml { .. } | Mode::Shell { .. } | Mode::Containers { .. } | Mode::NodeDetail { .. } | Mode::Logs { .. } => inspect::handle(event, st, cx),
    }
}

/// The table the keyboard is on and its row count, for screens that have one.
fn focused_table<'a>(st: &'a mut State, cx: &Cx) -> Option<(&'a mut TableState, usize)> {
    match &mut st.mode {
        Mode::List if st.current_kind != ResourceKind::Overview => Some((&mut st.table_state, cx.row_count)),
        Mode::Events { filter, scope, search, state, sort, .. } => {
            let len = k8s::filter_events(&cx.d.overview.events, *filter, scope.as_ref(), search, sort.spec).len();
            Some((state, len))
        }
        Mode::NamespacePick { names, filter, state, sort, .. } => {
            let len = filtered_names(names, filter, *sort, &st.favorites).len();
            Some((state, len))
        }
        Mode::Context { contexts, filter, state, .. } => {
            let len = ui::context_matches(contexts, filter).len();
            Some((state, len))
        }
        Mode::Containers { containers, state, .. } => Some((state, containers.len())),
        Mode::NodeDetail { state, .. } => Some((state, cx.d.node_detail_rows.len())),
        _ => None,
    }
}

/// Keys that work everywhere except while typing: `?`, `:` and `C`. True when the key
/// was one of them.
fn global_key(code: KeyCode, st: &mut State, active_context: &str) -> Result<bool> {
    if owns_keys(&st.mode) {
        return Ok(false);
    }
    match code {
        KeyCode::Char('?') => st.show_hints_panel = !st.show_hints_panel,
        // The current mode becomes `back`, so Esc returns to where `:` was pressed.
        KeyCode::Char(':') => {
            let back = Box::new(std::mem::replace(&mut st.mode, Mode::List));
            st.mode = Mode::Command { input: String::new(), selected: 0, back };
        }
        KeyCode::Char('C') => open_context_switcher(&mut st.mode, active_context),
        KeyCode::Char('X') => extensions::open(st),
        KeyCode::Char('P') => permissions::open(st),
        KeyCode::Char('!') => problems::open(st),
        KeyCode::Char('N') => notifications::open(st),
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State::new(icons::IconCache::halfblocks(), Favorites::default(), Config::default())
    }

    #[test]
    fn question_mark_toggles_the_commands_panel() {
        let mut st = state();
        assert!(global_key(KeyCode::Char('?'), &mut st, "ctx").unwrap());
        assert!(st.show_hints_panel);
        assert!(global_key(KeyCode::Char('?'), &mut st, "ctx").unwrap());
        assert!(!st.show_hints_panel);
    }

    #[test]
    fn colon_opens_the_command_line_and_remembers_where_it_came_from() {
        let mut st = state();
        st.mode = Mode::ResourcesDetail;
        assert!(global_key(KeyCode::Char(':'), &mut st, "ctx").unwrap());
        let Mode::Command { back, .. } = &st.mode else { panic!("not the command line") };
        assert!(matches!(**back, Mode::ResourcesDetail));
    }

    #[test]
    fn global_keys_are_plain_characters_while_typing() {
        let mut st = state();
        st.mode = Mode::Search;
        assert!(!global_key(KeyCode::Char('?'), &mut st, "ctx").unwrap());
        assert!(!global_key(KeyCode::Char(':'), &mut st, "ctx").unwrap());
        assert!(!st.show_hints_panel && matches!(st.mode, Mode::Search));
    }

    #[test]
    fn other_keys_are_not_global() {
        let mut st = state();
        assert!(!global_key(KeyCode::Char('x'), &mut st, "ctx").unwrap());
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn c_is_left_to_the_screens_that_use_it() {
        let mut st = State::new(icons::IconCache::halfblocks(), Favorites::default(), Config::default());
        assert!(!global_key(KeyCode::Char('c'), &mut st, "ctx").unwrap());
    }

    #[test]
    fn shift_e_opens_the_extensions_browser_from_anywhere() {
        let mut st = State::new(icons::IconCache::halfblocks(), Favorites::default(), Config::default());
        assert!(global_key(KeyCode::Char('X'), &mut st, "ctx").unwrap());
        assert!(matches!(st.mode, Mode::Extensions { .. }));
    }
}
