use super::*;
use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Utc};
use gpui_component::popover::Popover;

type Minute = DateTime<FixedOffset>;

// Indices always refer to the complete snapshot, independent of the visible
// columns, grouping and search. Metadata-only polls reuse that same array.
#[derive(Default)]
pub(super) struct RecentClosures {
    pub day: NaiveDate,
    today: usize,
    pub groups: BTreeMap<Minute, Vec<usize>>,
}

impl RecentClosures {
    pub fn new<T: TimeZone>(cards: &[Value], now: DateTime<T>) -> Self {
        let zone = now.timezone();
        let mut result = Self {
            day: now.date_naive(),
            ..Default::default()
        };
        for (index, card) in cards.iter().enumerate() {
            if card["kind"] != "issue" || card["status"] != "done" {
                continue;
            }
            let Ok(at) = s(card, "closed_at").parse::<DateTime<Utc>>() else {
                continue;
            };
            // Round the instant before converting to local time. Two different
            // minutes can have the same wall clock label when DST ends.
            let Some(at) = DateTime::from_timestamp_secs(at.timestamp().div_euclid(60) * 60) else {
                continue;
            };
            let minute = at.with_timezone(&zone).fixed_offset();
            if minute.date_naive() == result.day {
                result.today += 1;
            }
            if result.groups.len() == 3
                && result
                    .groups
                    .first_key_value()
                    .is_some_and(|(&oldest, _)| minute < oldest)
            {
                continue;
            }
            result.groups.entry(minute).or_default().push(index);
            if result.groups.len() > 3 {
                result.groups.pop_first();
            }
        }
        result
    }

    fn time_label(&self, minute: Minute) -> String {
        let format = if minute.date_naive() == self.day {
            "%H:%M"
        } else {
            "%m/%d %H:%M"
        };
        minute.format(format).to_string()
    }
}

impl Screen {
    pub(super) fn recent_closures(&self, cx: &Context<Self>) -> Div {
        let summary = &self.closures;
        let mut times = wrap().gap_1();
        for (i, (&minute, indices)) in summary.groups.iter().rev().enumerate() {
            let time = summary.time_label(minute);
            let count = t!("closed_count", n = indices.len()).into_owned();
            let (time_color, count_color) = if i == 0 { (TEAL, TEAL) } else { (SUB, INK) };
            let id = minute.timestamp() as u64;
            let trigger = Button::new(("closure-time", id))
                .ghost()
                .small()
                .min_w(px(96.))
                .accessibility_label(format!("{} {time} {count}", t!("recent_closures")))
                .when(i == 0, |button| button.bg(rgb(0xdff7ef)))
                .child(small(time).text_size(px(13.)).text_color(rgb(time_color)))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(count_color))
                        .child(count),
                );
            let screen = cx.entity();
            times = times.child(
                Popover::new(("closures", id))
                    .trigger(trigger)
                    .content(move |_, _, cx| screen.read(cx).closure_details(minute)),
            );
        }
        col()
            .gap_1()
            .max_w_full()
            .min_w(px(232.))
            .child(
                row()
                    .px_1()
                    .line_height(px(16.))
                    .justify_between()
                    .child(
                        row()
                            .gap_1()
                            .text_color(rgb(TEAL))
                            .child(IconName::CircleCheck)
                            .child(
                                small(t!("recent_closures").into_owned())
                                    .text_color(rgb(INK))
                                    .font_weight(FontWeight::SEMIBOLD),
                            ),
                    )
                    .child(small(t!("closed_today", n = summary.today).into_owned())),
            )
            .child(times)
    }

    fn closure_details(&self, minute: Minute) -> Div {
        let cards = list(&self.data, "cards");
        let mut issues = col()
            .id("closed-issues")
            .gap_1()
            .max_h(px(260.))
            .overflow_y_scroll();
        for &index in self.closures.groups.get(&minute).into_iter().flatten() {
            let card = &cards[index];
            let Some(url) = detail::github_url(card) else {
                continue;
            };
            let label = format!("{}#{}", s(card, "repo"), card["number"]);
            issues = issues.child(
                col()
                    .gap_0()
                    .flex_none()
                    .items_start()
                    .child(
                        Button::new(("closed-issue", index))
                            .link()
                            .small()
                            .max_w_full()
                            .label(label)
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                    .child(small(s(card, "title").to_owned()).w_full().truncate()),
            );
        }
        col()
            .w(px(316.))
            .child(
                row()
                    .justify_between()
                    .child(
                        small(t!("recent_closures").into_owned()).font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(small(minute.format("%Y-%m-%d %H:%M").to_string())),
            )
            .child(issues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closed(at: &str) -> Value {
        json!({"kind":"issue","status":"done","closed_at":at})
    }

    #[test]
    fn groups_the_latest_three_minutes_but_counts_the_whole_local_day() {
        let cards = [
            closed("2026-12-26T15:00:00Z"),
            closed("2026-12-26T23:32:59.500Z"),
            closed("2026-12-26T14:59:59Z"),
            closed("2026-12-27T08:08:12+09:00"),
            closed("2026-12-26T21:46:00Z"),
            closed("2026-12-27T08:32:00+09:00"),
        ];
        let now = "2026-12-27T08:40:00+09:00".parse::<Minute>().unwrap();
        let summary = RecentClosures::new(&cards, now);
        assert_eq!(summary.today, 5);
        let times: Vec<_> = summary
            .groups
            .iter()
            .rev()
            .map(|(&at, ids)| (summary.time_label(at), ids.as_slice()))
            .collect();
        assert_eq!(
            times,
            [
                ("08:32".into(), &[1, 5][..]),
                ("08:08".into(), &[3][..]),
                ("06:46".into(), &[4][..]),
            ]
        );
    }

    #[test]
    fn at_midnight_previous_minutes_keep_their_dates_and_leave_the_daily_count() {
        let cards = [closed("2026-12-26T14:59:00Z")];
        let before = "2026-12-26T23:59:59+09:00".parse::<Minute>().unwrap();
        assert_eq!(RecentClosures::new(&cards, before).today, 1);
        let summary = RecentClosures::new(&cards, before + chrono::Duration::seconds(1));
        assert_eq!(summary.today, 0);
        assert_eq!(
            summary.time_label(*summary.groups.keys().next().unwrap()),
            "12/26 23:59"
        );
    }

    #[test]
    fn ignores_prs_requests_open_issues_and_unknown_times() {
        let at = "2026-12-27T12:00:00Z";
        let cards = [
            json!({"kind":"issue","status":"todo","closed_at":at}),
            json!({"kind":"pr","status":"done","closed_at":at}),
            json!({"kind":"request","status":"done","closed_at":at}),
            json!({"kind":"issue","status":"done","updated_at":at}),
            closed("unavailable"),
        ];
        let summary = RecentClosures::new(&cards, at.parse::<Minute>().unwrap());
        assert!(summary.groups.is_empty());
        assert_eq!(summary.today, 0);
    }
}
