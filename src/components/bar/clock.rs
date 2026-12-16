use iced::{
    Alignment, Element, Length,
    widget::{Column, Row, button, container, row, text},
};

use crate::{
    config::{Clock, Theme},
    ui::{fonts, style},
};

use super::Message;

pub const CALENDAR_WIDTH: u32 = 280;
const CALENDAR_HEIGHT: u32 = 284;
const DAY_HEIGHT: u32 = 24;
const WEEK_ROWS: u32 = 6;

pub fn popup_height() -> u32 {
    let title_growth = fonts::standard_size(16).0 - 16.0;
    let navigation_growth = fonts::glyph_size(fonts::Icon::Previous, 15)
        .0
        .max(fonts::glyph_size(fonts::Icon::Next, 15).0)
        - 15.0;
    let footer_growth = fonts::standard_size(15).0 - 15.0;
    CALENDAR_HEIGHT
        + (WEEK_ROWS + 1) * (day_height() - DAY_HEIGHT)
        + extra_line_height(title_growth.max(navigation_growth))
        + extra_line_height(footer_growth)
}

fn day_height() -> u32 {
    let size = fonts::standard_size(13).0.max(fonts::monospace_size(13).0);
    DAY_HEIGHT + extra_line_height(size - 13.0)
}

fn extra_line_height(size_growth: f32) -> u32 {
    // Match Iced's default relative text line height.
    (size_growth.max(0.0) * 1.3).ceil() as u32
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Month {
    pub year: i32,
    pub month: u32,
}

impl Month {
    pub fn shift(self, delta: i32) -> Self {
        let base = i64::from(self.year) * 12 + i64::from(self.month) - 1;
        let shifted = (base + i64::from(delta)).clamp(12, 9999 * 12 + 11);
        Self {
            year: shifted.div_euclid(12) as i32,
            month: shifted.rem_euclid(12) as u32 + 1,
        }
    }

    pub fn days(self) -> u32 {
        let leap = self.year % 4 == 0 && (self.year % 100 != 0 || self.year % 400 == 0);
        match self.month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    /// Return the Sunday-based column of day 1 in the Gregorian calendar.
    pub fn first_weekday(self) -> u32 {
        let previous_year = self.year - 1;
        let days_before_year =
            previous_year * 365 + previous_year / 4 - previous_year / 100 + previous_year / 400;
        let days_before_month: u32 = (1..self.month)
            .map(|month| Self { month, ..self }.days())
            .sum();
        (days_before_year + days_before_month as i32 + 1).rem_euclid(7) as u32
    }

    fn name(self) -> &'static str {
        MONTHS[(self.month - 1) as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub month: Month,
    pub day: u32,
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl LocalTime {
    pub fn now() -> Option<Self> {
        let parts = crate::local_time::now()?;
        let year = parts.tm_year.checked_add(1900)?;
        let month = u32::try_from(parts.tm_mon.checked_add(1)?).ok()?;
        if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
            return None;
        }
        Some(Self {
            month: Month { year, month },
            day: parts.tm_mday as u32,
            weekday: parts.tm_wday as u32,
            hour: parts.tm_hour as u32,
            minute: parts.tm_min as u32,
            second: parts.tm_sec as u32,
        })
    }

    pub fn time(self, config: &Clock) -> String {
        let hour = if config.use_24_hour {
            format!("{:02}", self.hour)
        } else {
            (1 + (self.hour + 11) % 12).to_string()
        };
        let mut time = format!("{hour}:{:02}", self.minute);
        if config.show_seconds {
            time.push_str(&format!(":{:02}", self.second));
        }
        if !config.use_24_hour {
            time.push_str(if self.hour >= 12 { " PM" } else { " AM" });
        }
        time
    }

    pub fn label(self, config: &Clock) -> String {
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        format!(
            "{}, {} {}  {}",
            DAYS[self.weekday as usize],
            &self.month.name()[..3],
            self.day,
            self.time(config)
        )
    }
}

pub fn view(month: Month, now: LocalTime, theme: &Theme) -> Element<'_, Message> {
    let button = |label, action| {
        button(text(label).size(fonts::standard_size(15)))
            .style(style::control(theme, false))
            .on_press(action)
    };
    let title = row![
        month_button(fonts::Icon::Previous, "‹", -1, theme),
        container(text(format!("{} {}", month.name(), month.year)).size(fonts::standard_size(16)))
            .center_x(Length::Fill),
        month_button(fonts::Icon::Next, "›", 1, theme),
    ]
    .align_y(Alignment::Center);
    let weekdays = Row::with_children(
        ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"].map(|day| cell(day.into(), theme, false, true)),
    );

    let offset = month.first_weekday();
    let days = month.days();
    let mut body = Column::new().spacing(3).push(title).push(weekdays);
    for week in 0..WEEK_ROWS {
        let cells = (0..7).map(|weekday| {
            let date: u32 = week * 7 + weekday + 1;
            let day = date
                .checked_sub(offset)
                .filter(|day| (1..=days).contains(day));
            let is_today = month == now.month && day == Some(now.day);
            cell(
                day.map(|value| value.to_string()).unwrap_or_default(),
                theme,
                is_today,
                false,
            )
        });
        body = body.push(Row::with_children(cells));
    }

    let footer = row![
        button("Today", Message::CalendarToday),
        iced::widget::space::horizontal(),
        button("Close", Message::CloseCalendar),
    ]
    .align_y(Alignment::Center);
    container(body.push(footer))
        .padding(12)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| style::card(theme))
        .into()
}

fn month_button<'a>(
    icon: fonts::Icon,
    fallback: &'static str,
    offset: i32,
    theme: &'a Theme,
) -> Element<'a, Message> {
    button(fonts::glyph(icon, fallback, 15))
        .style(style::control(theme, false))
        .on_press(Message::ShiftMonth(offset))
        .into()
}

fn cell(value: String, theme: &Theme, today: bool, weekday: bool) -> Element<'_, Message> {
    let text_color = if today {
        theme.accent_foreground
    } else if weekday {
        theme.muted
    } else {
        theme.foreground
    };
    let day = if weekday {
        text(value).size(fonts::standard_size(13))
    } else {
        text(value)
            .font(fonts::monospace())
            .size(fonts::monospace_size(13))
    };
    container(day.color(style::color(text_color)))
        .center_x(Length::Fill)
        .center_y(day_height())
        .style(move |_| {
            if today {
                container::Style::default()
                    .background(style::color(theme.accent))
                    .border(iced::border::rounded(theme.radius))
            } else {
                container::Style::default()
            }
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_observes_gregorian_leap_and_month_boundaries() {
        assert_eq!(
            Month {
                year: 1900,
                month: 2
            }
            .days(),
            28
        );
        assert_eq!(
            Month {
                year: 2000,
                month: 2
            }
            .days(),
            29
        );
        let february = Month {
            year: 2024,
            month: 2,
        };
        assert_eq!(february.days(), 29);
        assert_eq!(february.first_weekday(), 4);
        assert_eq!(february.shift(1).first_weekday(), 5);

        let december = Month {
            year: 2026,
            month: 12,
        };
        let january = Month {
            year: 2027,
            month: 1,
        };
        assert_eq!(december.shift(1), january);
        assert_eq!(january.shift(-1), december);
        let earliest = Month { year: 1, month: 1 };
        let latest = Month {
            year: 9999,
            month: 12,
        };
        assert_eq!(earliest.shift(-1), earliest);
        assert_eq!(latest.shift(1), latest);
    }

    #[test]
    fn time_honors_seconds_and_handles_midnight_and_noon() {
        let midnight = LocalTime {
            month: Month {
                year: 2026,
                month: 12,
            },
            day: 15,
            weekday: 2,
            hour: 0,
            minute: 3,
            second: 4,
        };
        assert_eq!(midnight.time(&Clock::default()), "00:03");

        let am_pm = Clock {
            use_24_hour: false,
            show_seconds: true,
        };
        assert_eq!(midnight.time(&am_pm), "12:03:04 AM");
        assert_eq!(
            LocalTime {
                hour: 12,
                ..midnight
            }
            .time(&am_pm),
            "12:03:04 PM"
        );
    }
}
