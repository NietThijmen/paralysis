use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, Context, FontWeight, ListHorizontalSizingBehavior, SharedString,
    Task, Window,
};

use crate::components::{Segmented, TabBar};
use crate::exchange::{BodyFormat, Exchange};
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
    Pretty,
    Raw,
    Hex,
}

pub enum ResponseState {
    Sending { started: Instant },
    Received(Arc<Exchange>),
    Failed { message: SharedString, elapsed: Duration },
    Cancelled,
}

/// Status line and the tabbed viewer for the last response of the open request.
///
/// Keeps the last result of every request sent this session, so switching between
/// requests shows each one's own response.
pub struct ResponseView {
    results: HashMap<SharedString, ResponseState>,
    current: Option<SharedString>,
    active_tab: Tab,
    body_mode: BodyMode,
    /// Repaints the elapsed time while a request is in flight.
    ticker: Option<Task<()>>,
}

impl ResponseView {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            results: HashMap::new(),
            current: None,
            active_tab: Tab::Body,
            body_mode: BodyMode::Pretty,
            ticker: None,
        }
    }

    /// Show the result for the request `id`, if it has one.
    pub fn show(&mut self, id: SharedString, cx: &mut Context<Self>) {
        self.current = Some(id);
        cx.notify();
    }

    pub fn set_state(&mut self, id: SharedString, state: ResponseState, cx: &mut Context<Self>) {
        if let ResponseState::Received(exchange) = &state {
            // A fresh response opens on the most useful view of its body.
            self.body_mode = match exchange.body.format {
                BodyFormat::Json => BodyMode::Pretty,
                BodyFormat::Text | BodyFormat::Empty => BodyMode::Raw,
                BodyFormat::Binary => BodyMode::Hex,
            };
        }
        let sending = matches!(state, ResponseState::Sending { .. });
        self.results.insert(id, state);
        if sending {
            self.start_ticker(cx);
        }
        cx.notify();
    }

    fn start_ticker(&mut self, cx: &mut Context<Self>) {
        self.ticker = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let still_sending = this.update(cx, |this, cx| {
                let sending = this.results.values().any(|s| matches!(s, ResponseState::Sending { .. }));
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

    fn render_body(&self, exchange: &Arc<Exchange>, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        let body = &exchange.body;
        if body.format == BodyFormat::Empty {
            return muted(&theme, "The response has no body.").into_any_element();
        }

        let modes: Vec<(BodyMode, &str)> = [
            body.pretty.is_some().then_some((BodyMode::Pretty, "Pretty")),
            body.raw.is_some().then_some((BodyMode::Raw, "Raw")),
            Some((BodyMode::Hex, "Hex")),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mode = if modes.iter().any(|(m, _)| *m == self.body_mode) { self.body_mode } else { modes[0].0 };

        let lines = match mode {
            BodyMode::Pretty => body.pretty.clone(),
            BodyMode::Raw => body.raw.clone(),
            BodyMode::Hex => Some(body.hex.clone()),
        }
        .unwrap_or_default();
        let lines: Arc<Vec<SharedString>> = Arc::new(lines);

        let view = cx.entity().downgrade();
        let mode_ids: Vec<BodyMode> = modes.iter().map(|(m, _)| *m).collect();
        let toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .px_3()
            .py_1p5()
            .child(
                Segmented::new("body-mode", modes.iter().map(|(_, label)| *label))
                    .selected(mode_ids.iter().position(|m| *m == mode).unwrap_or(0))
                    .on_select(move |ix, _, cx| {
                        view.update(cx, |this, cx| {
                            this.body_mode = mode_ids[ix];
                            cx.notify();
                        })
                        .ok();
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(match (mode, body.hex_truncated) {
                        (BodyMode::Hex, true) => format!("{} lines (first 1 MB)", lines.len()),
                        _ => format!("{} lines", lines.len()),
                    }),
            );

        let gutter = px(8. * (lines.len().max(1).ilog10() as f32 + 2.));
        let line_theme = theme.clone();
        let show_numbers = mode != BodyMode::Hex;
        let list_lines = lines.clone();
        let longest = lines.iter().enumerate().max_by_key(|(_, l)| l.len()).map_or(0, |(ix, _)| ix);
        let list = uniform_list("body-lines", lines.len(), move |range, _, _| {
            range
                .map(|ix| {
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
                        .child(div().flex_none().child(list_lines[ix].clone()))
                })
                .collect()
        })
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(Some(longest))
        .flex_1()
        .px_3()
        .pb_2()
        .font_family(theme.font_mono.clone())
        .text_xs()
        .text_color(theme.text);

        div().flex().flex_col().size_full().child(toolbar).child(list).into_any_element()
    }

    fn render_headers(&self, exchange: &Exchange, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        let rows = exchange.response.headers.iter().map(|(name, value)| (name.clone(), value.clone()));
        scroll_area("headers", key_value_rows(&theme, rows)).into_any_element()
    }

    fn render_cookies(&self, exchange: &Exchange, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        if exchange.cookies.is_empty() {
            return div().p_3().child(muted(&theme, "The response set no cookies.")).into_any_element();
        }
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
        scroll_area("cookies", div().font_family(theme.font_mono.clone()).children(cookies)).into_any_element()
    }

    fn render_timeline(&self, exchange: &Exchange, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx).clone();
        let response = &exchange.response;
        let request = &exchange.request;
        let timing = response.timing;

        let section = |title: &str| {
            div()
                .pt_3()
                .pb_1()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(theme.text_muted)
                .child(title.to_uppercase())
        };

        let total = timing.total.as_secs_f32().max(f32::EPSILON);
        let bar = |label: &str, start: Duration, length: Duration| {
            let left = start.as_secs_f32() / total;
            let width = (length.as_secs_f32() / total).max(0.005);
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
                            .w(gpui::relative(width.min(1. - left)))
                            .rounded_sm()
                            .bg(theme.accent),
                    ),
                )
                .child(div().w(px(80.)).flex_none().text_right().child(format_duration(length)))
        };

        let mut sent_headers: Vec<(String, String)> = request.headers.clone();
        if let paralysis_http::Body::Bytes { content_type: Some(ct), data } = &request.body {
            if !sent_headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("content-type")) {
                sent_headers.push(("Content-Type".into(), ct.clone()));
            }
            sent_headers.push(("Content-Length".into(), data.len().to_string()));
        }

        let hops = response.redirects.iter().map(|hop| {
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
            .child(bar("Waiting (TTFB)", Duration::ZERO, timing.headers))
            .child(bar("Download", timing.headers, timing.download()))
            .child(bar("Total", Duration::ZERO, timing.total))
            .child(muted(&theme, "DNS, connect and TLS phases are not measured yet.").text_xs())
            .child(section("Request"))
            .child(div().pb_1().child(format!("{} {}", request.method, exchange.sent_url())))
            .child(key_value_rows(&theme, sent_headers.into_iter()))
            .child(muted(&theme, "The client also sends User-Agent and, when needed, Accept-Encoding and Host.").text_xs())
            .when(!response.redirects.is_empty(), |this| {
                this.child(section(&format!("Redirects ({})", response.redirects.len()))).children(hops)
            })
            .child(section("Response"))
            .child(key_value_rows(
                &theme,
                [
                    ("Final URL".to_string(), format!("{} {}", response.method, response.url)),
                    ("Version".to_string(), response.version.clone()),
                    (
                        "Remote address".to_string(),
                        response.remote_addr.map_or("unknown".to_string(), |addr| addr.to_string()),
                    ),
                    ("Body size".to_string(), format_size(response.size())),
                ]
                .into_iter(),
            ));
        scroll_area("timeline", content).into_any_element()
    }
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

impl Render for ResponseView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();

        let centered = |content: AnyElement| {
            div().flex().flex_col().size_full().items_center().justify_center().gap_2().p_6().child(content)
        };

        let state = self.current.as_ref().and_then(|id| self.results.get(id));
        let exchange = match state {
            None => {
                return centered(muted(&theme, "Send a request to see the response (⌘↩)").into_any_element());
            }
            Some(ResponseState::Sending { started }) => {
                return centered(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(div().text_color(theme.text).child(format!("Sending… {}", format_duration(started.elapsed()))))
                        .child(muted(&theme, "⌘. to cancel"))
                        .into_any_element(),
                );
            }
            Some(ResponseState::Cancelled) => {
                return centered(muted(&theme, "Request cancelled").into_any_element());
            }
            Some(ResponseState::Failed { message, elapsed }) => {
                return centered(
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
                        .when(!elapsed.is_zero(), |this| {
                            this.child(muted(&theme, &format!("after {}", format_duration(*elapsed))))
                        })
                        .into_any_element(),
                );
            }
            Some(ResponseState::Received(exchange)) => exchange.clone(),
        };

        let response = &exchange.response;
        let reason = response.reason.unwrap_or("");
        let status_line = div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .text_sm()
            .child(
                div()
                    .px_2()
                    .rounded_md()
                    .bg(theme.status_color(response.status).opacity(0.18))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.status_color(response.status))
                    .child(format!("{} {reason}", response.status)),
            )
            .child(div().text_color(theme.text_muted).child(format_duration(response.timing.total)))
            .child(div().text_color(theme.text_muted).child(format_size(response.size())))
            .when(!response.redirects.is_empty(), |this| {
                let n = response.redirects.len();
                this.child(
                    div()
                        .text_color(theme.status_redirect)
                        .child(format!("{n} redirect{}", if n == 1 { "" } else { "s" })),
                )
            });

        let count = |n: usize| if n == 0 { String::new() } else { format!(" {n}") };
        let labels = TABS.map(|tab| match tab {
            Tab::Body => "Body".to_string(),
            Tab::Headers => format!("Headers{}", count(response.headers.len())),
            Tab::Cookies => format!("Cookies{}", count(exchange.cookies.len())),
            Tab::Timeline => "Timeline".to_string(),
            Tab::Asserts => "Asserts".to_string(),
            Tab::History => "History".to_string(),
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

        let content = match self.active_tab {
            Tab::Body => self.render_body(&exchange, cx),
            Tab::Headers => self.render_headers(&exchange, cx),
            Tab::Cookies => self.render_cookies(&exchange, cx),
            Tab::Timeline => self.render_timeline(&exchange, cx),
            Tab::Asserts => div().p_3().child(muted(&theme, "Asserts are not implemented yet.")).into_any_element(),
            Tab::History => div().p_3().child(muted(&theme, "History is not implemented yet.")).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(status_line)
            .child(tabs)
            .child(div().flex().flex_col().flex_1().min_h_0().child(content))
    }
}
