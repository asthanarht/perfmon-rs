//! Alerts for counters that stay above or below a fixed value.

use std::{collections::HashMap, fmt, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::{
    collector::SeriesId,
    path::CounterPath,
    process::{ProcessUsage, Resource},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Condition {
    Above,
    Below,
}

impl Condition {
    pub fn symbol(self) -> char {
        match self {
            Self::Above => '>',
            Self::Below => '<',
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlertRule {
    /// A wildcard watches every monitored instance separately.
    pub counter: CounterPath,
    pub condition: Condition,
    pub threshold: f64,
    /// Consecutive readings that must match.
    pub samples: u32,
}

impl fmt::Display for AlertRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let symbol = self.condition.symbol();
        write!(f, "{} {symbol} {}", self.counter, self.threshold)?;
        if self.samples > 1 {
            write!(f, " for {} samples", self.samples)?;
        }
        Ok(())
    }
}

impl AlertRule {
    pub fn covers(&self, path: &CounterPath) -> bool {
        if !self.counter.is_wildcard() {
            return self.counter.key() == path.key();
        }
        let Some(instance) = &path.instance else {
            return false;
        };
        let pattern = self.counter.instance.as_deref().unwrap_or_default();
        self.counter.with_instance("").key() == path.with_instance("").key()
            && matches(&pattern.to_lowercase(), &instance.to_lowercase())
    }

    fn holds(&self, value: f64) -> bool {
        match self.condition {
            Condition::Above => value > self.threshold,
            Condition::Below => value < self.threshold,
        }
    }
}

/// Whether `text` matches a pattern in which `*` stands for anything.
fn matches(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(text) = text.strip_prefix(start) else {
        return false;
    };
    let mut starts = text.char_indices().map(|(i, _)| i).chain([text.len()]);
    starts.any(|i| matches(rest, &text[i..]))
}

/// A rule that came to apply to a counter.
#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    /// Counts up from 1 over the life of the collector.
    pub number: u64,
    pub rule: Arc<AlertRule>,
    pub series: SeriesId,
    pub path: CounterPath,
    pub t: f64,
    pub value: f64,
    /// The process that uses most of the resource the counter is about.
    pub process: Option<ProcessUsage>,
}

impl Alert {
    pub(crate) fn resource(&self) -> Resource {
        Resource::for_counter(&self.path.object, &self.path.counter)
    }
}

struct Watched {
    rule: Arc<AlertRule>,
    /// Matching readings in a row; `None` for counters it does not cover.
    streaks: HashMap<SeriesId, Option<u32>>,
}

/// Decides when rules come to apply. Each fires once, and again only after a
/// reading that did not match.
#[derive(Default)]
pub(crate) struct Watch {
    rules: Vec<Watched>,
    fired: u64,
}

impl Watch {
    /// Rules that were already there carry on where they were.
    pub fn set(&mut self, rules: Vec<AlertRule>) {
        let mut old = std::mem::take(&mut self.rules);
        for rule in rules {
            if self.rules.iter().any(|w| *w.rule == rule) {
                continue;
            }
            let known = old.iter().position(|w| *w.rule == rule);
            self.rules.push(match known {
                Some(index) => old.swap_remove(index),
                None => Watched {
                    rule: Arc::new(rule),
                    streaks: HashMap::new(),
                },
            });
        }
    }

    pub fn is_active(&self, series: SeriesId) -> bool {
        self.rules.iter().any(|w| {
            let streak = w.streaks.get(&series).copied().flatten();
            streak.is_some_and(|n| n >= w.rule.samples)
        })
    }

    /// Takes a reading, and returns the alerts it sets off.
    pub fn check(
        &mut self,
        series: SeriesId,
        path: &CounterPath,
        t: f64,
        value: f64,
    ) -> Vec<Alert> {
        let mut alerts = Vec::new();
        for Watched { rule, streaks } in &mut self.rules {
            let streak = streaks
                .entry(series)
                .or_insert_with(|| rule.covers(path).then_some(0));
            let Some(streak) = streak else { continue };
            if !rule.holds(value) {
                *streak = 0;
                continue;
            }
            *streak = streak.saturating_add(1);
            if *streak == rule.samples {
                self.fired += 1;
                alerts.push(Alert {
                    number: self.fired,
                    rule: Arc::clone(rule),
                    series,
                    path: path.clone(),
                    t,
                    value,
                    process: None,
                });
            }
        }
        alerts
    }

    pub fn retain(&mut self, exists: impl Fn(SeriesId) -> bool) {
        for watched in &mut self.rules {
            watched.streaks.retain(|id, _| exists(*id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(counter: &str, condition: Condition, threshold: f64, samples: u32) -> AlertRule {
        AlertRule {
            counter: counter.parse().unwrap(),
            condition,
            threshold,
            samples,
        }
    }

    #[test]
    fn fires_once_per_streak() {
        let path: CounterPath = r"\Memory\Available MBytes".parse().unwrap();
        let low = rule(r"\MEMORY\available mbytes", Condition::Below, 500.0, 3);
        let id = SeriesId(1);
        let mut watch = Watch::default();
        watch.set(vec![low.clone()]);
        let fired = |watch: &mut Watch, values: &[f64]| -> Vec<usize> {
            let check = |v: &f64| watch.check(id, &path, 0.0, *v).len();
            values.iter().map(check).collect()
        };
        assert_eq!(
            fired(&mut watch, &[4.0, 4.0, 600.0, 4.0, 4.0, 4.0, 4.0]),
            [0, 0, 0, 0, 0, 1, 0]
        );
        assert!(watch.is_active(id));
        assert_eq!(fired(&mut watch, &[500.0, 1.0, 1.0]), [0, 0, 0]);
        assert!(!watch.is_active(id));
        // Changing other rules does not restart the count.
        let other = rule(r"\Memory\Available MBytes", Condition::Above, 1e9, 1);
        watch.set(vec![other, low]);
        assert_eq!(fired(&mut watch, &[1.0]), [1]);
    }

    #[test]
    fn wildcards_watch_each_instance() {
        let covers = |pattern: &str, path: &str| {
            rule(pattern, Condition::Above, 1.0, 1).covers(&path.parse().unwrap())
        };
        assert!(covers(r"\Processor(*)\% C", r"\processor(_Total)\% C"));
        assert!(!covers(r"\Processor(*)\% C", r"\Processor(0)\% D"));
        assert!(!covers(r"\Processor(*)\% C", r"\\PC\Processor(0)\% C"));
        assert!(covers(r"\Process(chr*me*)\X", r"\Process(chrome#12)\X"));
        assert!(!covers(r"\Process(chrome*)\X", r"\Process(xchrome)\X"));

        let mut watch = Watch::default();
        watch.set(vec![rule(r"\P(*)\C", Condition::Above, 1.0, 1)]);
        for (id, instance) in [(1, "a"), (2, "b")] {
            let path = CounterPath::new("P", Some(instance), "C");
            let alerts = watch.check(SeriesId(id), &path, 0.0, 2.0);
            assert_eq!(alerts[0].number, id);
        }
    }
}
