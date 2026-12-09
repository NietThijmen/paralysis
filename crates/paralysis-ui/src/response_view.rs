use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    combine_highlights, div, img, prelude::*, px, uniform_list, AnyElement, App, Context, Entity, FontWeight,
    HighlightStyle, ListHorizontalSizingBehavior, ObjectFit, ScrollStrategy, SharedString, StyledImage, StyledText,
    Subscription, Task, UniformListScrollHandle, Window,
};

use paralysis_history::{History, Summary};
use paralysis_http::Timing;
use paralysis_script::TestResult;

use crate::code::{self, Language};
use crate::components::text_input::{self, TextInput, TextInputEvent};
use crate::components::{Segmented, TabBar};
use crate::diff_view::{self, Diff};
use crate::exchange::{self, BodyFormat, Exchange, Lines};
use crate::theme::Theme;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Body,
    Headers,
    Cookies,
    Timeline,
    Asserts,
    History,
}

const TABS: [Tab; 6] = [Tab::Body, Tab::Headers, Tab::Cookies, Tab::Timeline, Tab::Asserts, Tab::History];

#[derive(Clone, Copy, PartialEq, Eq)]
enum BodyMode {
    Preview,
    Pretty,
    Raw,
    Hex,
}

/// Search matches as (line, byte range in the line).
type Matches = Arc<Vec<(usize, std::ops::Range<usize>)>>;

pub enum ResponseState {
    Sending { started: Instant },
    Received(Arc<Exchange>),
    Failed { message: SharedString, elapsed: Duration },
    Cancelled,
}

#[derive(Default)]
enum HistoryList {
    #[default]
    NotLoaded,
    Loading,
    Loaded(Vec<Summary>),
    Failed(SharedString),
}

pub enum ResponseEvent {
    /// Forget the saved cookies of the selected environment.
    ClearCookies,
}

impl gpui::EventEmitter<ResponseEvent> for ResponseView {}

/// Asserts, script tests, logs and script errors of one send. Kept for the session
/// only; history does not store them.
#[derive(Clone, Debug, Default)]
pub struct Checks {
    pub asserts: Vec<TestResult>,
    pub tests: Vec<TestResult>,
    pub logs: Vec<String>,
    pub script_error: Option<String>,
}

impl Checks {
    fn failed(&self) -> usize {
        self.asserts.iter().chain(&self.tests).filter(|t| !t.passed).count() + usize::from(self.script_error.is_some())
    }

    fn total(&self) -> usize {
        self.asserts.len() + self.tests.len()
    }
}

/// Everything the view knows about one request.
#[derive(Default)]
struct Slot {
    state: Option<ResponseState>,
    /// Checks of the shown result, when it was sent this session.
    checks: Option<Checks>,
    /// The history entry `state` shows, when it is one.
    entry: Option<String>,
    /// When the shown result was sent; `None` for one that was not recorded.
    sent_at: Option<SystemTime>,
    history: HistoryList,
    /// History entries picked to compare (at most two), and their diff once loaded.
    compare: Vec<String>,
    diff: Option<Result<Diff, SharedString>>,
}

/// Status line and the tabbed viewer for the response of the open request, and that
/// request's history.
///
/// Keeps the shown result of every request, so switching between requests shows each
/// one's own response. A request opened without a result this session shows its most
/// recent one from history.
pub struct ResponseView {
    store: Option<History>,
    /// Bumped when the workspace changes, so loads for the old one are dropped.
    generation: u64,
    slots: HashMap<SharedString, Slot>,
    current: Option<SharedString>,
    active_tab: Tab,
    body_mode: BodyMode,
    /// Repaints the elapsed time while a request is in flight.
    ticker: Option<Task<()>>,
    search: Entity<TextInput>,
    /// The current match among the search matches.
    search_index: usize,
    /// A path such as `items[*].id` that narrows a JSON body.
    filter: Entity<TextInput>,
    body_scroll: UniformListScrollHandle,
    /// The filter result for (body, path).
    filtered: Option<(usize, String, Result<Lines, String>)>,
    /// The search matches for (lines, query).
    matches: Option<(usize, String, Matches)>,
    _subscriptions: Vec<Subscription>,
}

impl ResponseView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx).placeholder("Search"));
        let filter = cx.new(|cx| TextInput::new(cx).placeholder("Filter: items[*].id"));
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, _: &TextInputEvent, cx| {
                this.search_index = 0;
                this.reveal_match(cx);
                cx.notify();
            }),
            cx.subscribe(&filter, |_, _, _: &TextInputEvent, cx| cx.notify()),
        ];
        Self {
            search,
            search_index: 0,
            filter,
            body_scroll: UniformListScrollHandle::new(),
            filtered: None,
            matches: None,
            _subscriptions: subscriptions,
            store: None,
            generation: 0,
            slots: HashMap::new(),
            current: None,
            active_tab: Tab::Body,
            body_mode: BodyMode::Pretty,
            ticker: None,
        }
    }

    /// Use the history of a newly loaded workspace, forgetting all results.
    pub fn set_history(&mut self, store: Option<History>, cx: &mut Context<Self>) {
        self.store = store;
        self.generation += 1;
        self.slots.clear();
        self.current = None;
        cx.notify();
    }

    /// Show the result for the request `id`, if it has one.
    pub fn show(&mut self, id: SharedString, cx: &mut Context<Self>) {
        self.current = Some(id.clone());
        self.load_history(id, cx);
        cx.notify();
    }

    /// Show a result that is not in history: sending, cancelled or refused before it
    /// was sent.
    pub fn set_state(&mut self, id: SharedString, state: ResponseState, cx: &mut Context<Self>) {
        self.put(id, state, None, None, cx);
    }

    /// Show the result of a finished send, and add it to the history list when it was
    /// recorded.
    pub fn finish(
        &mut self,
        id: SharedString,
        state: ResponseState,
        sent_at: SystemTime,
        recorded: Option<Summary>,
        checks: Checks,
        cx: &mut Context<Self>,
    ) {
        let entry = recorded.as_ref().map(|summary| summary.id.clone());
        if checks.failed() > 0 {
            // Failures matter more than the body.
            self.active_tab = Tab::Asserts;
        }
        if let (Some(summary), Some(slot)) = (recorded, self.slots.get_mut(&id)) {
            if let HistoryList::Loaded(list) = &mut slot.history {
                list.insert(0, summary);
                list.truncate(self.store.as_ref().map_or(paralysis_history::LIMIT, History::keep));
            }
        }
        self.put(id.clone(), state, entry, Some(sent_at), cx);
        if let Some(slot) = self.slots.get_mut(&id) {
            slot.checks = Some(checks);
        }
    }

    fn put(
        &mut self,
        id: SharedString,
        state: ResponseState,
        entry: Option<String>,
        sent_at: Option<SystemTime>,
        cx: &mut Context<Self>,
    ) {
        if let ResponseState::Received(exchange) = &state {
            // A fresh response opens on the most useful view of its body.
            self.body_mode = match exchange.body.format {
                BodyFormat::Json | BodyFormat::Markup if exchange.body.pretty.is_some() => BodyMode::Pretty,
                BodyFormat::Image => BodyMode::Preview,
                BodyFormat::Json | BodyFormat::Markup | BodyFormat::Text | BodyFormat::Empty => BodyMode::Raw,
                BodyFormat::Binary => BodyMode::Hex,
            };
        }
        let sending = matches!(state, ResponseState::Sending { .. });
        let slot = self.slots.entry(id).or_default();
        slot.state = Some(state);
        slot.checks = None;
        slot.entry = entry;
        slot.sent_at = sent_at;
        if sending {
            self.start_ticker(cx);
        }
        cx.notify();
    }

    /// Read the request's history list once, and show its newest entry if the request
    /// has no result yet.
    fn load_history(&mut self, id: SharedString, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else { return };
        let slot = self.slots.entry(id.clone()).or_default();
        if !matches!(slot.history, HistoryList::NotLoaded) {
            return;
        }
        slot.history = HistoryList::Loading;
        let generation = self.generation;
        let request_id = id.to_string();
        cx.spawn(async move |this, cx| {
            let list = cx.background_spawn(async move { store.list(&request_id) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let slot = this.slots.entry(id.clone()).or_default();
                let newest = match list {
                    Ok(list) => {
                        let newest = list.first().map(|summary| summary.id.clone());
                        slot.history = HistoryList::Loaded(list);
                        newest
                    }
                    Err(err) => {
                        slot.history = HistoryList::Failed(err.to_string().into());
                        None
                    }
                };
                if let Some(entry) = newest.filter(|_| slot.state.is_none()) {
                    this.open_entry(id, entry, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Load the history entry `entry` of request `id` and show it.
    fn open_entry(&mut self, id: SharedString, entry: String, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else { return };
        let slot = self.slots.entry(id.clone()).or_default();
        // A request in flight keeps its place; its result arrives soon.
        if matches!(slot.state, Some(ResponseState::Sending { .. })) || slot.entry.as_ref() == Some(&entry) {
            return;
        }
        let generation = self.generation;
        let request_id = id.to_string();
        let entry_id = entry.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_spawn(async move {
                    let entry = store.load(&request_id, &entry_id)?;
                    let sent_at = entry.sent_at;
                    Ok::<_, std::io::Error>((exchange::prepare(entry), sent_at))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation
                    || this.slots.get(&id).is_some_and(|s| matches!(s.state, Some(ResponseState::Sending { .. })))
                {
                    return;
                }
                match loaded {
                    Ok((state, sent_at)) => this.put(id, state, Some(entry), Some(sent_at), cx),
                    Err(err) => {
                        let message = format!("Could not read this history entry: {err}").into();
                        this.put(id, ResponseState::Failed { message, elapsed: Duration::ZERO }, Some(entry), None, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Mark or unmark a history entry for comparing; with two marked, load the diff.
    fn toggle_compare(&mut self, entry: String, cx: &mut Context<Self>) {
        let (Some(store), Some(id)) = (self.store.clone(), self.current.clone()) else { return };
        let slot = self.slots.entry(id.clone()).or_default();
        if let Some(ix) = slot.compare.iter().position(|e| *e == entry) {
            slot.compare.remove(ix);
            slot.diff = None;
            cx.notify();
            return;
        }
        if slot.compare.len() == 2 {
            slot.compare.clear();
            slot.diff = None;
        }
        slot.compare.push(entry);
        cx.notify();
        if slot.compare.len() < 2 {
            return;
        }
        // Older first, so the diff reads old → new.
        let mut pair = slot.compare.clone();
        pair.sort();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let request_id = id.to_string();
            let (old_id, new_id) = (pair[0].clone(), pair[1].clone());
            let diff = cx
                .background_spawn(async move {
                    let old = store.load(&request_id, &old_id)?;
                    let new = store.load(&request_id, &new_id)?;
                    let label = |entry: &paralysis_history::Entry| format_ago(entry.sent_at);
                    Ok::<_, std::io::Error>(Diff::new(
                        "",
                        &label(&old),
                        &entry_text(&old),
                        &label(&new),
                        &entry_text(&new),
                    ))
                })
                .await
                .map_err(|err| SharedString::from(format!("Could not read the sends: {err}")));
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if let Some(slot) = this.slots.get_mut(&id) {
                    if slot.compare.len() == 2 {
                        slot.diff = Some(diff);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn close_compare(&mut self, cx: &mut Context<Self>) {
        if let Some(slot) = self.current.as_ref().and_then(|id| self.slots.get_mut(id)) {
            slot.compare.clear();
            slot.diff = None;
            cx.notify();
        }
    }

    fn clear_history(&mut self, cx: &mut Context<Self>) {
        let (Some(store), Some(id)) = (self.store.clone(), self.current.clone()) else { return };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let request_id = id.to_string();
            let cleared = cx.background_spawn(async move { store.clear(&request_id) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let slot = this.slots.entry(id).or_default();
                slot.history = match cleared {
                    Ok(()) => HistoryList::Loaded(Vec::new()),
                    Err(err) => HistoryList::Failed(format!("Could not clear the history: {err}").into()),
                };
                slot.entry = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_ticker(&mut self, cx: &mut Context<Self>) {
        self.ticker = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let still_sending = this.update(cx, |this, cx| {
                let sending =
                    this.slots.values().any(|slot| matches!(slot.state, Some(ResponseState::Sending { .. })));
                if sending {
                    cx.notify();
                }
                sending
            });
            if !matches!(still_sending, Ok(true)) {
                break;
            }
        }));
    }

    /// The lines the body view shows: the mode's, or the filter's result.
    fn body_lines(&mut self, exchange: &Exchange, mode: BodyMode, cx: &App) -> Result<Lines, String> {
        let body = &exchange.body;
        let base = match mode {
            BodyMode::Pretty => body.pretty.clone(),
            BodyMode::Raw => body.raw.clone(),
            BodyMode::Hex => Some(body.hex.clone()),
            BodyMode::Preview => None,
        }
        .unwrap_or_default();
        let path = self.filter.read(cx).text().trim().to_string();
        let Some(json) = body.json.as_ref().filter(|_| !path.is_empty() && mode != BodyMode::Hex) else {
            return Ok(base);
        };
        let key = Arc::as_ptr(json) as usize;
        if let Some((cached_key, cached_path, result)) = &self.filtered {
            if *cached_key == key && *cached_path == path {
                return result.clone();
            }
        }
        let result = match paralysis_vars::path::query(json, &path) {
            Ok(Some(value)) => Ok(exchange::json_lines(&value)),
            Ok(None) => Err(format!("Nothing at `{path}`")),
            Err(err) => Err(err),
        };
        self.filtered = Some((key, path, result.clone()));
        result
    }

    /// Lines of `lines` that contain the search text, case-insensitively.
    fn search_matches(&mut self, lines: &Lines, cx: &App) -> Matches {
        let query = self.search.read(cx).text().to_lowercase();
        let key = Arc::as_ptr(lines) as usize;
        if let Some((cached_key, cached_query, matches)) = &self.matches {
            if *cached_key == key && *cached_query == query {
                return matches.clone();
            }
        }
        let mut matches = Vec::new();
        if !query.is_empty() {
            for (ix, line) in lines.iter().enumerate() {
                // Lowercasing can change byte lengths outside ASCII; match on ASCII-
                // lowercased text so ranges stay valid for the original line.
                let lower = line.to_ascii_lowercase();
                let needle = query.to_ascii_lowercase();
                let mut from = 0;
                while let Some(at) = lower[from..].find(&needle) {
                    let start = from + at;
                    matches.push((ix, start..start + needle.len()));
                    from = start + needle.len().max(1);
                }
            }
        }
        let matches = Arc::new(matches);
        self.matches = Some((key, query, matches.clone()));
        matches
    }

    fn step_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some((_, _, matches)) = &self.matches {
            if !matches.is_empty() {
                self.search_index = (self.search_index as isize + delta).rem_euclid(matches.len() as isize) as usize;
                self.reveal_match(cx);
                cx.notify();
            }
        }
    }

    fn reveal_match(&mut self, _cx: &mut Context<Self>) {
        if let Some((_, _, matches)) = &self.matches {
            if let Some((line, _)) = matches.get(self.search_index) {
                self.body_scroll.scroll_to_item(*line, ScrollStrategy::Center);
            }
        }
    }

    fn render_body(&mut self, exchange: &Arc<Exchange>, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        let body = &exchange.body;
        if body.format == BodyFormat::Empty {
            return div().p_3().child(muted(&theme, "The response has no body.")).into_any_element();
        }

        let modes: Vec<(BodyMode, &str)> = [
            body.image.is_some().then_some((BodyMode::Preview, "Preview")),
            body.pretty.is_some().then_some((BodyMode::Pretty, "Pretty")),
            body.raw.is_some().then_some((BodyMode::Raw, "Raw")),
            Some((BodyMode::Hex, "Hex")),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mode = if modes.iter().any(|(m, _)| *m == self.body_mode) { self.body_mode } else { modes[0].0 };

        let view = cx.entity().downgrade();
        let mode_ids: Vec<BodyMode> = modes.iter().map(|(m, _)| *m).collect();
        let segmented = Segmented::new("body-mode", modes.iter().map(|(_, label)| *label))
            .selected(mode_ids.iter().position(|m| *m == mode).unwrap_or(0))
            .on_select(move |ix, _, cx| {
                view.update(cx, |this, cx| {
                    this.body_mode = mode_ids[ix];
                    cx.notify();
                })
                .ok();
            });

        if mode == BodyMode::Preview {
            let image = body.image.clone().expect("Preview is offered only for images");
            return div()
                .flex()
                .flex_col()
                .size_full()
                .child(div().flex().items_center().justify_between().px_3().py_1p5().child(segmented).child(
                    div().text_xs().text_color(theme.text_muted).child(format!("{} bytes", exchange.response.body.len())),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .p_3()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(img(image).max_w_full().max_h_full().object_fit(ObjectFit::Contain)),
                )
                .into_any_element();
        }

        let lines = self.body_lines(exchange, mode, cx);
        let (lines, filter_error) = match lines {
            Ok(lines) => (lines, None),
            Err(err) => (Arc::new(Vec::new()), Some(err)),
        };
        let matches = self.search_matches(&lines, cx);
        let current = matches.get(self.search_index.min(matches.len().saturating_sub(1))).cloned();
        let searching = !self.search.read(cx).text().is_empty();

        let step = |delta: isize, label: &'static str, id: &'static str| {
            div()
                .id(id)
                .px_1()
                .rounded_sm()
                .cursor_pointer()
                .text_color(theme.text_muted)
                .hover(|style| style.text_color(theme.text))
                .on_click(cx.listener(move |this, _, _, cx| this.step_match(delta, cx)))
                .child(label)
        };
        let toolbar = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .child(segmented)
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .text_xs()
                    .on_action(cx.listener(|this, _: &text_input::Newline, _, cx| this.step_match(1, cx)))
                    .on_action(cx.listener(|this, _: &text_input::Down, _, cx| this.step_match(1, cx)))
                    .on_action(cx.listener(|this, _: &text_input::Up, _, cx| this.step_match(-1, cx)))
                    .child(self.search.clone()),
            )
            .when(searching, |this| {
                let position = if matches.is_empty() {
                    "0/0".to_string()
                } else {
                    format!("{}/{}", self.search_index.min(matches.len() - 1) + 1, matches.len())
                };
                this.child(div().text_xs().text_color(theme.text_muted).child(position))
                    .child(step(-1, "↑", "search-prev"))
                    .child(step(1, "↓", "search-next"))
            })
            .when(body.json.is_some() && mode != BodyMode::Hex, |this| {
                this.child(div().flex_1().min_w(px(120.)).text_xs().font_family(theme.font_mono.clone()).child(self.filter.clone()))
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(match (mode, body.hex_truncated) {
                        (BodyMode::Hex, true) => format!("{} lines (first 1 MB)", lines.len()),
                        _ => format!("{} lines", lines.len()),
                    })
                    .when(exchange.body_truncated, |this| {
                        let limit = self.store.as_ref().map_or(paralysis_history::MAX_BODY, History::max_body);
                        this.child(format!(" · history kept the first {}", format_size(limit as u64)))
                    }),
            );

        let gutter = px(8. * (lines.len().max(1).ilog10() as f32 + 2.));
        let line_theme = theme.clone();
        let show_numbers = mode != BodyMode::Hex;
        let language = if mode == BodyMode::Hex { Language::Plain } else { body.language };
        let list_lines = lines.clone();
        let list_matches = matches.clone();
        let longest = lines.iter().enumerate().max_by_key(|(_, l)| l.len()).map_or(0, |(ix, _)| ix);
        let list = uniform_list("body-lines", lines.len(), move |range, _, _| {
            range
                .map(|ix| {
                    let line = list_lines[ix].clone();
                    let syntax = code::spans(language, &line, None)
                        .into_iter()
                        .map(|(range, token)| (range, HighlightStyle::color(token.color(&line_theme))));
                    let first = list_matches.partition_point(|(l, _)| *l < ix);
                    let found = list_matches[first..].iter().take_while(|(l, _)| *l == ix).map(|(l, range)| {
                        let is_current = current.as_ref().is_some_and(|(cl, cr)| cl == l && cr == range);
                        let bg = if is_current { line_theme.warning.opacity(0.55) } else { line_theme.warning.opacity(0.25) };
                        (range.clone(), HighlightStyle { background_color: Some(bg), ..Default::default() })
                    });
                    let highlights: Vec<_> = combine_highlights(syntax, found).collect();
                    div()
                        .flex()
                        .whitespace_nowrap()
                        .when(show_numbers, |this| {
                            this.child(
                                div()
                                    .flex_none()
                                    .w(gutter)
                                    .pr_2()
                                    .text_right()
                                    .text_color(line_theme.text_placeholder)
                                    .child((ix + 1).to_string()),
                            )
                        })
                        .child(div().flex_none().child(StyledText::new(line).with_highlights(highlights)))
                })
                .collect()
        })
        .track_scroll(self.body_scroll.clone())
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(Some(longest))
        .flex_1()
        .px_3()
        .pb_2()
        .font_family(theme.font_mono.clone())
        .text_xs()
        .text_color(theme.text);

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(toolbar)
            .when_some(filter_error, |this, err| this.child(div().px_3().py_1().text_xs().text_color(theme.text_muted).child(err)))
            .child(list)
            .into_any_element()
    }

    fn render_headers(&self, exchange: &Exchange, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        let rows = exchange.response.headers.iter().map(|(name, value)| (name.clone(), value.clone()));
        scroll_area("headers", key_value_rows(&theme, rows)).into_any_element()
    }

    fn render_cookies(&self, exchange: &Exchange, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        let sent = exchange.request.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("cookie")).map(|(_, v)| v.clone());
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .pb_2()
            .text_xs()
            .text_color(theme.text_muted)
            .child("Cookies set by responses are saved per environment in local/cookies.yaml and sent back on matching requests.")
            .child(
                div()
                    .id("clear-cookies")
                    .flex_none()
                    .px_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.surface_hover).text_color(theme.text))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::ClearCookies)))
                    .child("Clear saved cookies"),
            );
        let cookies = exchange.cookies.iter().map(|cookie| {
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .py_1p5()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().font_weight(FontWeight::BOLD).child(cookie.name.clone()))
                        .child(div().min_w_0().text_color(theme.text).child(cookie.value.clone())),
                )
                .when(!cookie.attributes.is_empty(), |this| {
                    this.child(div().text_xs().text_color(theme.text_muted).child(cookie.attributes.join(" · ")))
                })
        });
        let content = div()
            .child(header)
            .when_some(sent, |this, sent| {
                this.child(div().pb_2().text_xs().text_color(theme.text_muted).child("Sent with the request"))
                    .child(div().pb_3().font_family(theme.font_mono.clone()).text_xs().child(sent))
            })
            .child(div().pb_1().text_xs().text_color(theme.text_muted).child(if exchange.cookies.is_empty() {
                "The response set no cookies."
            } else {
                "Set by the response"
            }))
            .child(div().font_family(theme.font_mono.clone()).children(cookies));
        scroll_area("cookies", content).into_any_element()
    }

    fn render_timeline(&self, exchange: &Exchange, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        let response = &exchange.response;
        let request = &exchange.request;

        let section = |title: &str| {
            div()
                .pt_3()
                .pb_1()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(theme.text_muted)
                .child(title.to_uppercase())
        };

        // Every hop of a redirect chain on one time axis: the waterfall.
        struct Hop<'a> {
            status: u16,
            method: &'a str,
            url: &'a str,
            timing: Timing,
        }
        let mut hops: Vec<Hop> = response
            .redirects
            .iter()
            .map(|hop| Hop { status: hop.status, method: &hop.method, url: &hop.url, timing: hop.timing })
            .collect();
        hops.push(Hop { status: response.status, method: &response.method, url: &response.url, timing: response.timing });
        let chained = hops.len() > 1;
        let total = response.timing.total;
        let axis = total.as_secs_f32().max(f32::EPSILON);

        let bar = |label: &str, start: Duration, end: Duration, color: gpui::Hsla| {
            let left = (start.as_secs_f32() / axis).clamp(0., 1.);
            let width = (end.saturating_sub(start).as_secs_f32() / axis).max(0.004).min(1. - left);
            div()
                .flex()
                .items_center()
                .gap_2()
                .py_0p5()
                .child(div().w(px(110.)).flex_none().text_color(theme.text_muted).child(label.to_string()))
                .child(
                    div().flex_1().h(px(8.)).relative().child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(gpui::relative(left))
                            .w(gpui::relative(width))
                            .rounded_sm()
                            .bg(color),
                    ),
                )
                .child(div().w(px(70.)).flex_none().text_right().child(format_duration(end.saturating_sub(start))))
        };
        let note = |label: &str, text: &str| {
            div()
                .flex()
                .gap_2()
                .py_0p5()
                .child(div().w(px(110.)).flex_none().text_color(theme.text_muted).child(label.to_string()))
                .child(div().text_color(theme.text_placeholder).child(text.to_string()))
        };

        let mut waterfall = div().flex().flex_col();
        let last = hops.len() - 1;
        for (ix, hop) in hops.iter().enumerate() {
            let t = hop.timing;
            if chained {
                waterfall = waterfall.child(
                    div()
                        .flex()
                        .gap_2()
                        .pt(if ix == 0 { px(0.) } else { px(6.) })
                        .pb_0p5()
                        .child(div().flex_none().text_color(theme.status_color(hop.status)).child(hop.status.to_string()))
                        .child(div().flex_none().text_color(theme.text_muted).child(hop.method.to_string()))
                        .child(div().min_w_0().truncate().child(hop.url.to_string())),
                );
            }
            if t.reused_connection {
                waterfall = waterfall.child(note("Connection", "reused: no DNS lookup, TCP connect or TLS handshake"));
            } else {
                waterfall = waterfall.children(
                    [
                        ("DNS lookup", t.dns, theme.phase_dns),
                        ("TCP connect", t.connect, theme.phase_connect),
                        ("TLS handshake", t.tls, theme.phase_tls),
                    ]
                    .into_iter()
                    .filter_map(|(label, span, color)| span.map(|span| bar(label, span.start, span.end, color))),
                );
            }
            waterfall = waterfall.child(bar("Waiting", t.connected(), t.headers, theme.phase_waiting));
            if ix == last {
                waterfall = waterfall.child(bar("Download", t.headers, t.total, theme.phase_download));
            }
        }
        waterfall = waterfall.child(
            div().mt_1().pt_1().border_t_1().border_color(theme.border).child(bar("Total", Duration::ZERO, total, theme.text_muted)),
        );

        let timing = response.timing;
        let resolved = if !response.resolved.is_empty() {
            response.resolved.iter().map(|ip| ip.to_string()).collect::<Vec<_>>().join(", ")
        } else if timing.reused_connection {
            "no lookup (connection reused)".to_string()
        } else {
            "no lookup (IP address)".to_string()
        };
        let connection = if timing.reused_connection {
            "reused".to_string()
        } else {
            let phases: Vec<String> = [("DNS", timing.dns), ("TCP", timing.connect), ("TLS", timing.tls)]
                .into_iter()
                .filter_map(|(name, span)| span.map(|span| format!("{name} {}", format_duration(span.duration()))))
                .collect();
            format!("new ({})", phases.join(" + "))
        };

        let mut sent_headers: Vec<(String, String)> = request.headers.clone();
        if let paralysis_http::Body::Bytes { content_type: Some(ct), data } = &request.body {
            if !sent_headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("content-type")) {
                sent_headers.push(("Content-Type".into(), ct.clone()));
            }
            sent_headers.push(("Content-Length".into(), data.len().to_string()));
        }

        let redirect_rows = response.redirects.iter().map(|hop| {
            let location = hop
                .headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("location"))
                .map_or("", |(_, v)| v.as_str());
            div()
                .flex()
                .gap_2()
                .py_0p5()
                .child(div().flex_none().text_color(theme.status_color(hop.status)).child(hop.status.to_string()))
                .child(div().flex_none().text_color(theme.text_muted).child(hop.method.clone()))
                .child(div().min_w_0().child(format!("{} → {location}", hop.url)))
        });

        let content = div()
            .font_family(theme.font_mono.clone())
            .text_xs()
            .child(section("Timing"))
            .child(waterfall)
            .child(section("Connection"))
            .child(key_value_rows(
                &theme,
                [
                    ("Remote address".to_string(), response.remote_addr.map_or("unknown".to_string(), |a| a.to_string())),
                    ("DNS".to_string(), resolved),
                    ("Connection".to_string(), connection),
                    ("HTTP version".to_string(), response.version.clone()),
                ]
                .into_iter(),
            ))
            .child(section("Request"))
            .child(div().pb_1().child(format!("{} {}", request.method, exchange.sent_url())))
            .child(key_value_rows(&theme, sent_headers.into_iter()))
            .child(muted(&theme, "The client also sends User-Agent and, when needed, Accept-Encoding and Host.").text_xs())
            .when(!response.redirects.is_empty(), |this| {
                this.child(section(&format!("Redirects ({})", response.redirects.len()))).children(redirect_rows)
            })
            .child(section("Response"))
            .child(key_value_rows(
                &theme,
                [
                    ("Final URL".to_string(), format!("{} {}", response.method, response.url)),
                    ("Body size".to_string(), format_size(response.size())),
                    ("Sent".to_string(), format_ago(exchange.sent_at)),
                ]
                .into_iter(),
            ));
        scroll_area("timeline", content).into_any_element()
    }

    fn render_history(&self, slot: Option<&Slot>, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        if self.store.is_none() {
            return div().p_3().child(muted(&theme, "History needs a workspace.")).into_any_element();
        }
        let list = match slot.map(|slot| &slot.history) {
            None | Some(HistoryList::NotLoaded | HistoryList::Loading) => {
                return div().p_3().child(muted(&theme, "Loading history…")).into_any_element();
            }
            Some(HistoryList::Failed(message)) => {
                return div().p_3().child(div().text_sm().text_color(theme.error).child(message.clone())).into_any_element();
            }
            Some(HistoryList::Loaded(list)) => list,
        };
        if list.is_empty() {
            return div().p_3().child(muted(&theme, "Nothing sent yet.")).into_any_element();
        }
        let shown = slot.and_then(|slot| slot.entry.as_deref());
        let id = self.current.clone().unwrap_or_default();

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .px_3()
            .py_1p5()
            .text_xs()
            .text_color(theme.text_muted)
            .child(format!(
                "{} {} · newest {} kept · ⇄ marks two to compare",
                list.len(),
                if list.len() == 1 { "send" } else { "sends" },
                self.store.as_ref().map_or(paralysis_history::LIMIT, History::keep)
            ))
            .child(
                div()
                    .id("clear-history")
                    .px_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.surface_hover).text_color(theme.text))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_history(cx)))
                    .child("Clear"),
            );

        let rows = list.iter().enumerate().map(|(ix, summary)| {
            let selected = shown == Some(summary.id.as_str());
            let (badge, color) = match summary.status {
                Some(status) => (status.to_string(), theme.status_color(status)),
                None => ("ERR".to_string(), theme.error),
            };
            let detail = [summary.environment.clone(), summary.error.clone()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            let entry = summary.id.clone();
            let request_id = id.clone();
            let marked = slot.is_some_and(|slot| slot.compare.contains(&summary.id));
            let toggle = summary.id.clone();
            div()
                .id(("history-entry", ix))
                .flex()
                .flex_col()
                .gap_0p5()
                .px_3()
                .py_1p5()
                .border_b_1()
                .border_color(theme.border)
                .cursor_pointer()
                .when(selected, |this| this.bg(theme.surface_selected))
                .when(!selected, |this| this.hover(|style| style.bg(theme.surface_hover)))
                .on_click(cx.listener(move |this, _, _, cx| this.open_entry(request_id.clone(), entry.clone(), cx)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .w(px(36.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(color)
                                .child(badge),
                        )
                        .child(div().flex_none().text_color(theme.text_muted).child(summary.method.clone()))
                        .child(div().flex_1().min_w_0().truncate().child(summary.url.clone()))
                        .child(div().flex_none().text_color(theme.text_muted).child(format_duration(summary.elapsed)))
                        .when(summary.status.is_some(), |this| {
                            this.child(div().flex_none().w(px(60.)).text_right().text_color(theme.text_muted).child(format_size(summary.size)))
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(px(80.))
                                .text_right()
                                .text_color(theme.text_muted)
                                .child(format_ago(summary.sent_at)),
                        )
                        .child(
                            div()
                                .id(("compare", ix))
                                .flex_none()
                                .px_1()
                                .rounded_sm()
                                .text_color(if marked { theme.accent_hover } else { theme.text_placeholder })
                                .hover(|style| style.text_color(theme.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_compare(toggle.clone(), cx)
                                }))
                                .child("⇄"),
                        ),
                )
                .when(!detail.is_empty(), |this| {
                    this.child(div().pl(px(44.)).truncate().text_color(theme.text_placeholder).child(detail))
                })
        });

        let diff = slot.and_then(|slot| slot.diff.clone());
        let compare_pending = slot.is_some_and(|slot| slot.compare.len() == 1);
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .when(compare_pending, |this| {
                this.child(div().px_3().pb_1p5().text_xs().text_color(theme.text_muted).child("Mark one more send to compare."))
            })
            .when_some(diff, |this, diff| {
                let body = match diff {
                    Ok(diff) => diff_view::render(&theme, &diff).into_any_element(),
                    Err(err) => div().text_color(theme.error).child(err).into_any_element(),
                };
                this.child(
                    div()
                        .flex()
                        .justify_between()
                        .px_3()
                        .py_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .child(div().text_color(theme.text).child("Comparing two sends"))
                        .child(
                            div()
                                .id("close-compare")
                                .text_color(theme.text_muted)
                                .cursor_pointer()
                                .hover(|style| style.text_color(theme.text))
                                .on_click(cx.listener(|this, _, _, cx| this.close_compare(cx)))
                                .child("Close"),
                        ),
                )
                .child(div().id("history-diff").flex_1().min_h_0().overflow_y_scroll().px_3().pb_2().child(body))
            })
            .child(
                div()
                    .id("history")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(theme.border)
                    .font_family(theme.font_mono.clone())
                    .text_xs()
                    .children(rows),
            )
            .into_any_element()
    }
}

impl ResponseView {
    fn render_checks(&self, checks: Option<&Checks>, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        let Some(checks) = checks else {
            return div()
                .p_3()
                .child(muted(
                    &theme,
                    "Send the request to run its asserts and scripts. Results are kept for this session only.",
                ))
                .into_any_element();
        };
        let result_row = |result: &TestResult| {
            div()
                .flex()
                .gap_2()
                .py_0p5()
                .child(
                    div()
                        .flex_none()
                        .text_color(if result.passed { theme.status_success } else { theme.error })
                        .child(if result.passed { "✓" } else { "✕" }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(div().font_family(theme.font_mono.clone()).child(result.name.clone()))
                        .when_some(result.detail.clone(), |this, detail| {
                            this.child(div().text_xs().text_color(theme.text_muted).child(detail))
                        }),
                )
        };
        let heading = |text: &str| div().pt_2().text_xs().text_color(theme.text_muted).child(text.to_string());
        let nothing = checks.total() == 0 && checks.logs.is_empty() && checks.script_error.is_none();
        div()
            .id("checks")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .text_sm()
            .flex()
            .flex_col()
            .gap_1()
            .when_some(checks.script_error.clone(), |this, error| {
                this.child(div().text_color(theme.error).child("Post-response script failed"))
                    .child(div().font_family(theme.font_mono.clone()).text_xs().child(error))
            })
            .when(!checks.asserts.is_empty(), |this| {
                this.child(heading("Asserts")).children(checks.asserts.iter().map(result_row))
            })
            .when(!checks.tests.is_empty(), |this| {
                this.child(heading("Script tests")).children(checks.tests.iter().map(result_row))
            })
            .when(!checks.logs.is_empty(), |this| {
                this.child(heading("Script log")).child(
                    div()
                        .font_family(theme.font_mono.clone())
                        .text_xs()
                        .children(checks.logs.iter().map(|line| div().child(line.clone()))),
                )
            })
            .when(nothing, |this| {
                this.child(muted(&theme, "This request has no asserts or scripts. Add them in the Assert and Scripts tabs."))
            })
            .into_any_element()
    }
}

/// A send as text for comparing: the request line and headers, the request body, then
/// the status, headers and body of the response. JSON bodies are pretty-printed so
/// the diff is per field.
fn entry_text(entry: &paralysis_history::Entry) -> String {
    fn body_text(bytes: &[u8]) -> String {
        match std::str::from_utf8(bytes) {
            Ok(text) => serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .and_then(|value| serde_json::to_string_pretty(&value).ok())
                .unwrap_or_else(|| text.to_string()),
            Err(_) => format!("({} bytes of binary data)", bytes.len()),
        }
    }
    let request = &entry.request;
    let mut out = format!("{} {}\n", request.method, request.url);
    for (name, value) in &request.query {
        out.push_str(&format!("  ?{name}={value}\n"));
    }
    for (name, value) in &request.headers {
        out.push_str(&format!("{name}: {value}\n"));
    }
    if let paralysis_http::Body::Bytes { data, .. } = &request.body {
        out.push('\n');
        out.push_str(&body_text(data));
        out.push('\n');
    }
    out.push_str("\n────────\n\n");
    match &entry.outcome {
        paralysis_history::Outcome::Response { response, .. } => {
            out.push_str(&format!("{} {}\n", response.status, response.reason.unwrap_or_default()));
            for (name, value) in &response.headers {
                out.push_str(&format!("{name}: {value}\n"));
            }
            out.push('\n');
            out.push_str(&body_text(&response.body));
        }
        paralysis_history::Outcome::Failed { message, .. } => out.push_str(&format!("Failed: {message}")),
    }
    out.push('\n');
    out
}

fn muted(theme: &Theme, text: &str) -> gpui::Div {
    div().text_sm().text_color(theme.text_muted).child(text.to_string())
}

fn scroll_area(id: &'static str, child: impl IntoElement) -> impl IntoElement {
    div().id(id).size_full().overflow_y_scroll().px_3().pb_3().text_sm().child(child)
}

fn key_value_rows(theme: &Theme, rows: impl Iterator<Item = (String, String)>) -> gpui::Div {
    div().flex().flex_col().font_family(theme.font_mono.clone()).text_xs().children(rows.map(|(name, value)| {
        div()
            .flex()
            .gap_3()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(gpui::relative(0.32)).flex_none().text_color(theme.text_muted).child(name))
            .child(div().flex_1().min_w_0().text_color(theme.text).child(value))
    }))
}

fn format_size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.),
    }
}

fn format_duration(duration: Duration) -> String {
    let ms = duration.as_secs_f64() * 1000.;
    if ms < 10. {
        format!("{ms:.1} ms")
    } else if ms < 10_000. {
        format!("{ms:.0} ms")
    } else {
        format!("{:.1} s", ms / 1000.)
    }
}

/// `just now`, `5 min ago`, `3 h ago`, `2 days ago`.
fn format_ago(time: SystemTime) -> String {
    let secs = SystemTime::now().duration_since(time).unwrap_or_default().as_secs();
    match secs {
        0..10 => "just now".to_string(),
        10..60 => format!("{secs} s ago"),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        86_400..172_800 => "yesterday".to_string(),
        _ => format!("{} days ago", secs / 86_400),
    }
}

impl Render for ResponseView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();

        let centered = |content: AnyElement| {
            div().flex().flex_col().size_full().items_center().justify_center().gap_2().p_6().child(content)
        };

        let slot = self.current.as_ref().and_then(|id| self.slots.get(id));
        let state = slot.and_then(|slot| slot.state.as_ref());
        let history_len = match slot.map(|slot| &slot.history) {
            Some(HistoryList::Loaded(list)) => list.len(),
            _ => 0,
        };
        if state.is_none() && history_len == 0 {
            return centered(muted(&theme, "Send a request to see the response (⌘↩)").into_any_element()).into_any_element();
        }
        let exchange = match state {
            Some(ResponseState::Received(exchange)) => Some(exchange.clone()),
            _ => None,
        };
        let sent_at = slot.and_then(|slot| slot.sent_at);

        let status_line = div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .text_sm();
        let badge = |text: String, color: gpui::Hsla| {
            div().px_2().rounded_md().bg(color.opacity(0.18)).font_weight(FontWeight::BOLD).text_color(color).child(text)
        };
        let status_line = match state {
            Some(ResponseState::Received(exchange)) => {
                let response = &exchange.response;
                status_line
                    .child(badge(
                        format!("{} {}", response.status, response.reason.unwrap_or("")),
                        theme.status_color(response.status),
                    ))
                    .child(div().text_color(theme.text_muted).child(format_duration(response.timing.total)))
                    .child(div().text_color(theme.text_muted).child(format_size(response.size())))
                    .when(!response.redirects.is_empty(), |this| {
                        let n = response.redirects.len();
                        this.child(
                            div()
                                .text_color(theme.status_redirect)
                                .child(format!("{n} redirect{}", if n == 1 { "" } else { "s" })),
                        )
                    })
            }
            Some(ResponseState::Sending { started }) => status_line
                .child(div().text_color(theme.text).child(format!("Sending… {}", format_duration(started.elapsed()))))
                .child(muted(&theme, "⌘. to cancel")),
            Some(ResponseState::Failed { elapsed, .. }) => status_line
                .child(badge("Failed".into(), theme.error))
                .when(!elapsed.is_zero(), |this| {
                    this.child(div().text_color(theme.text_muted).child(format!("after {}", format_duration(*elapsed))))
                }),
            Some(ResponseState::Cancelled) => status_line.child(muted(&theme, "Cancelled")),
            None => status_line.child(muted(&theme, "Loading…")),
        };
        // Say when a finished send went out, which matters most for one from history.
        let finished = matches!(state, Some(ResponseState::Received(_) | ResponseState::Failed { .. }));
        let status_line = status_line.when_some(sent_at.filter(|_| finished), |this, sent_at| {
            this.child(div().flex_1()).child(div().text_xs().text_color(theme.text_muted).child(format_ago(sent_at)))
        });

        let count = |n: usize| if n == 0 { String::new() } else { format!(" {n}") };
        let labels = TABS.map(|tab| match tab {
            Tab::Body => "Body".to_string(),
            Tab::Headers => format!("Headers{}", count(exchange.as_ref().map_or(0, |e| e.response.headers.len()))),
            Tab::Cookies => format!("Cookies{}", count(exchange.as_ref().map_or(0, |e| e.cookies.len()))),
            Tab::Timeline => "Timeline".to_string(),
            Tab::Asserts => match slot.and_then(|slot| slot.checks.as_ref()) {
                Some(checks) if checks.failed() > 0 => format!("Asserts ✕{}", checks.failed()),
                Some(checks) if checks.total() > 0 => format!("Asserts ✓{}", checks.total()),
                _ => "Asserts".to_string(),
            },
            Tab::History => format!("History{}", count(history_len)),
        });
        let view = cx.entity().downgrade();
        let tabs = TabBar::new("response-tabs", labels)
            .selected(TABS.iter().position(|t| *t == self.active_tab).unwrap_or(0))
            .on_select(move |ix, _, cx| {
                view.update(cx, |view, cx| {
                    view.active_tab = TABS[ix];
                    cx.notify();
                })
                .ok();
            });

        let content = match (self.active_tab, state, &exchange) {
            (Tab::History, _, _) => self.render_history(slot, cx),
            (Tab::Asserts, _, _) => self.render_checks(slot.and_then(|slot| slot.checks.as_ref()), cx),
            (Tab::Body, _, Some(exchange)) => self.render_body(exchange, cx),
            (Tab::Headers, _, Some(exchange)) => self.render_headers(exchange, cx),
            (Tab::Cookies, _, Some(exchange)) => self.render_cookies(exchange, cx),
            (Tab::Timeline, _, Some(exchange)) => self.render_timeline(exchange, cx),
            (_, Some(ResponseState::Failed { message, .. }), _) => centered(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .max_w(px(520.))
                    .child(div().font_weight(FontWeight::BOLD).text_color(theme.error).child("Request failed"))
                    .child(
                        div()
                            .text_sm()
                            .text_center()
                            .font_family(theme.font_mono.clone())
                            .text_color(theme.text)
                            .child(message.clone()),
                    )
                    .into_any_element(),
            )
            .into_any_element(),
            (_, Some(ResponseState::Sending { .. }), _) => {
                centered(muted(&theme, "Waiting for the response…").into_any_element()).into_any_element()
            }
            (_, Some(ResponseState::Cancelled), _) => {
                centered(muted(&theme, "Request cancelled").into_any_element()).into_any_element()
            }
            _ => centered(muted(&theme, "Pick a response in History, or send the request (⌘↩)").into_any_element())
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(status_line)
            .child(tabs)
            .child(div().flex().flex_col().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}
