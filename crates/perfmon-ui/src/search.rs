//! Typo-tolerant search over every counter, run on a worker thread.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use crossbeam_channel::{Sender, unbounded};
use perfmon_pdh::Catalog;

const MAX_HITS: usize = 60;
const COUNTER_WEIGHT: f32 = 1.0;
const OBJECT_WEIGHT: f32 = 0.8;
const INSTANCE_WEIGHT: f32 = 0.7;
const DESCRIPTION_WEIGHT: f32 = 0.35;

/// Everyday words for things that PDH names differently.
const ALIASES: [(&str, &str); 7] = [
    ("cpu", "processor"),
    ("ram", "memory"),
    ("nic", "network"),
    ("hdd", "disk"),
    ("ssd", "disk"),
    ("latency", "sec"),
    ("throughput", "bytes"),
];

/// Suggested before anything is typed, and favoured among similar matches.
const POPULAR: [(&str, &str); 10] = [
    ("Processor", "% Processor Time"),
    ("Processor Information", "% Processor Utility"),
    ("Memory", "Available MBytes"),
    ("Memory", "% Committed Bytes In Use"),
    ("PhysicalDisk", "% Disk Time"),
    ("PhysicalDisk", "Disk Bytes/sec"),
    ("PhysicalDisk", "Avg. Disk Queue Length"),
    ("Network Interface", "Bytes Total/sec"),
    ("System", "Processor Queue Length"),
    ("Process", "% Processor Time"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub object: String,
    pub counter: String,
    /// The instance the query named, or else the object's default.
    pub instance: Option<String>,
    pub multi_instance: bool,
    pub description: String,
}

type WordId = u32;

struct Entry {
    object: usize,
    counter: usize,
    name: Vec<WordId>,
    description: Vec<WordId>,
    /// Ranking bonus for the counters people usually mean.
    boost: f32,
}

struct ObjectWords {
    name: Vec<WordId>,
    instances: Vec<Vec<WordId>>,
}

pub struct Index {
    catalog: Arc<Catalog>,
    vocabulary: Vec<String>,
    objects: Vec<ObjectWords>,
    entries: Vec<Entry>,
}

impl Index {
    pub fn new(catalog: Arc<Catalog>) -> Self {
        let mut ids = HashMap::new();
        let mut vocabulary = Vec::new();
        let mut intern = |text: &str| -> Vec<WordId> {
            let mut list: Vec<_> = words(text)
                .into_iter()
                .map(|word| {
                    *ids.entry(word).or_insert_with_key(|word: &String| {
                        vocabulary.push(word.clone());
                        (vocabulary.len() - 1) as WordId
                    })
                })
                .collect();
            list.sort_unstable();
            list.dedup();
            list
        };
        let mut objects = Vec::new();
        let mut entries = Vec::new();
        for (o, object) in catalog.objects.iter().enumerate() {
            objects.push(ObjectWords {
                name: intern(&object.name),
                instances: object.instances.iter().map(|i| intern(i)).collect(),
            });
            for (c, counter) in object.counters.iter().enumerate() {
                entries.push(Entry {
                    object: o,
                    counter: c,
                    name: intern(&counter.name),
                    description: intern(&counter.description),
                    boost: boost(&object.name, &counter.name),
                });
            }
        }
        Self {
            catalog,
            vocabulary,
            objects,
            entries,
        }
    }

    pub fn search(&self, query: &str) -> Vec<Hit> {
        let tokens = split(query);
        if tokens.is_empty() {
            return self.suggestions();
        }
        // Scoring each distinct word once makes the scan over entries cheap.
        let scores: Vec<Vec<f32>> = tokens.iter().map(|t| self.score_vocabulary(t)).collect();
        let best = |words: &[WordId], token: usize| {
            let score = |&word: &WordId| scores[token][word as usize];
            words.iter().map(score).fold(0.0, f32::max)
        };

        // Per object: instances that match some token, with their scores.
        let instances: Vec<Vec<(usize, Vec<f32>)>> = self
            .objects
            .iter()
            .map(|object| {
                let score = |words: &Vec<WordId>| -> Vec<f32> {
                    (0..tokens.len()).map(|t| best(words, t)).collect()
                };
                let mut matching: Vec<_> = object
                    .instances
                    .iter()
                    .map(score)
                    .enumerate()
                    .filter(|(_, s)| s.iter().any(|&s| s > 0.0))
                    .collect();
                let total = |s: &[f32]| s.iter().sum::<f32>();
                matching.sort_by(|a, b| total(&b.1).total_cmp(&total(&a.1)));
                matching.truncate(50);
                matching
            })
            .collect();

        let mut hits: Vec<(f32, usize, Option<usize>)> = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let object = &self.objects[entry.object];
            let base: Vec<f32> = (0..tokens.len())
                .map(|t| {
                    let fields = [
                        COUNTER_WEIGHT * best(&entry.name, t),
                        OBJECT_WEIGHT * best(&object.name, t),
                        DESCRIPTION_WEIGHT * best(&entry.description, t),
                    ];
                    let top = fields.into_iter().fold(0.0, f32::max);
                    // Reward agreement between fields a little.
                    top + 0.2 * (fields.iter().sum::<f32>() - top)
                })
                .collect();
            let combine = |instance: Option<&Vec<f32>>| -> Option<f32> {
                let mut total = 0.0;
                for (t, &base) in base.iter().enumerate() {
                    let named = instance.map_or(0.0, |s| INSTANCE_WEIGHT * s[t]);
                    let score = base.max(named);
                    if score <= 0.0 {
                        return None;
                    }
                    total += score;
                }
                Some(total / base.len() as f32)
            };
            let mut top = combine(None).map(|score| (score, None));
            for (i, scores) in &instances[entry.object] {
                if let Some(score) = combine(Some(scores))
                    && top.is_none_or(|(best, _)| score > best + 0.001)
                {
                    top = Some((score, Some(*i)));
                }
            }
            if let Some((score, instance)) = top {
                let brevity = 0.01 * entry.name.len().min(10) as f32;
                hits.push((score + entry.boost - brevity, index, instance));
            }
        }
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        hits.truncate(MAX_HITS);
        hits.into_iter()
            .map(|(_, entry, instance)| self.hit(&self.entries[entry], instance))
            .collect()
    }

    fn suggestions(&self) -> Vec<Hit> {
        let find = |&(object, counter): &(&str, &str)| {
            let entry = self.entries.iter().filter(|e| e.boost > 0.0).find(|e| {
                let info = &self.catalog.objects[e.object];
                info.name == object && info.counters[e.counter].name == counter
            })?;
            Some(self.hit(entry, None))
        };
        POPULAR.iter().filter_map(find).collect()
    }

    fn hit(&self, entry: &Entry, instance: Option<usize>) -> Hit {
        let object = &self.catalog.objects[entry.object];
        let counter = &object.counters[entry.counter];
        let named = instance.map(|i| object.instances[i].as_str());
        Hit {
            object: object.name.clone(),
            counter: counter.name.clone(),
            instance: named.or(object.default_instance()).map(str::to_owned),
            multi_instance: object.multi_instance,
            description: counter.description.clone(),
        }
    }

    fn score_vocabulary(&self, token: &str) -> Vec<f32> {
        let alias = ALIASES.iter().find(|(from, _)| *from == token);
        self.vocabulary
            .iter()
            .map(|word| {
                let direct = score_word(token, word);
                alias.map_or(direct, |(_, to)| direct.max(0.95 * score_word(to, word)))
            })
            .collect()
    }
}

fn boost(object: &str, counter: &str) -> f32 {
    let rank = POPULAR.iter().position(|&p| p == (object, counter));
    rank.map_or(0.0, |rank| 0.15 - 0.01 * rank as f32)
}

fn split(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Lowercase words of a name, plus the parts of names like `PhysicalDisk`.
fn words(text: &str) -> Vec<String> {
    let mut words = split(text);
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let mut parts: Vec<String> = Vec::new();
        let mut previous_lower = false;
        for c in word.chars() {
            if parts.is_empty() || (c.is_uppercase() && previous_lower) {
                parts.push(String::new());
            }
            previous_lower = c.is_lowercase();
            if let Some(part) = parts.last_mut() {
                part.extend(c.to_lowercase());
            }
        }
        if parts.len() > 1 {
            words.extend(parts);
        }
    }
    words
}

/// How well one query token matches one word, from 0 (not at all) to 1.
fn score_word(token: &str, word: &str) -> f32 {
    if token == word {
        return 1.0;
    }
    let (a, b): (Vec<char>, Vec<char>) = (token.chars().collect(), word.chars().collect());
    if word.starts_with(token) {
        return 0.8 + 0.1 * a.len() as f32 / b.len() as f32;
    }
    let inside = if a.len() >= 3 && word.contains(token) {
        // Letters buried in a long word are likely there by chance, as "tme"
        // is in "startmenuexperiencehost".
        0.3 + 0.25 * a.len() as f32 / b.len() as f32
    } else {
        0.0
    };
    inside.max(score_typo(&a, &b))
}

/// Similarity by edit distance relative to length, or 0 if too different.
fn score_typo(a: &[char], b: &[char]) -> f32 {
    let allowed = match a.len() {
        0..=2 => return 0.0,
        // So few letters resemble many words, so the first has to be right.
        3 if a[0] != b[0] || b.len() > 4 => return 0.0,
        3..=7 => 1,
        _ => 2,
    };
    // Numbers are identifiers, so "1234" must not match "1235".
    if a.iter().any(char::is_ascii_digit) {
        return 0.0;
    }
    let similarity = |b: &[char]| {
        let distance = edit_distance(a, b);
        let longest = a.len().max(b.len()) as f32;
        (distance <= allowed).then_some(1.0 - distance as f32 / longest)
    };
    if a.len().abs_diff(b.len()) <= allowed
        && let Some(similarity) = similarity(b)
    {
        return 0.75 * similarity;
    }
    if b.len() > a.len()
        && let Some(similarity) = similarity(&b[..a.len()])
    {
        return 0.6 * similarity;
    }
    0.0
}

/// Edits needed to turn `a` into `b`, counting a swap of neighbours as one.
fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut before = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut current = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let substitute = previous[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            current[j] = substitute.min(previous[j] + 1).min(current[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                current[j] = current[j].min(before[j - 2] + 1);
            }
        }
        before = std::mem::replace(&mut previous, current);
    }
    previous[b.len()]
}

#[derive(Default)]
pub struct Results {
    pub query: String,
    pub hits: Vec<Hit>,
}

/// Answers the most recent query without blocking the caller.
pub struct SearchWorker {
    queries: Sender<(String, Arc<Catalog>)>,
    results: Arc<Mutex<Arc<Results>>>,
}

impl SearchWorker {
    pub fn spawn(on_update: impl Fn() + Send + 'static) -> Self {
        let (queries, receiver) = unbounded::<(String, Arc<Catalog>)>();
        let results = Arc::new(Mutex::new(Arc::new(Results::default())));
        let shared = Arc::clone(&results);
        std::thread::spawn(move || {
            let mut index: Option<Index> = None;
            while let Ok(first) = receiver.recv() {
                let (query, catalog) = receiver.try_iter().last().unwrap_or(first);
                let index = match &mut index {
                    Some(index) if Arc::ptr_eq(&index.catalog, &catalog) => index,
                    stale => stale.insert(Index::new(catalog)),
                };
                let hits = index.search(&query);
                let results = Arc::new(Results { query, hits });
                *shared.lock().unwrap_or_else(PoisonError::into_inner) = results;
                on_update();
            }
        });
        Self { queries, results }
    }

    pub fn query(&self, text: &str, catalog: &Arc<Catalog>) {
        let _ = self.queries.send((text.to_owned(), Arc::clone(catalog)));
    }

    pub fn results(&self) -> Arc<Results> {
        Arc::clone(&self.results.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[cfg(test)]
mod tests {
    use perfmon_pdh::{CounterInfo, ObjectInfo};

    use super::*;

    fn index() -> Index {
        let object = |name: &str, instances: &[&str], counters: &[(&str, &str)]| ObjectInfo {
            name: name.into(),
            counters: counters
                .iter()
                .map(|(name, description)| CounterInfo {
                    name: (*name).into(),
                    description: (*description).into(),
                })
                .collect(),
            instances: instances.iter().map(|&i| i.into()).collect(),
            multi_instance: !instances.is_empty(),
        };
        let catalog = Catalog {
            objects: vec![
                object(
                    "Process",
                    &["_Total", "chrome", "notepad", "StartMenuExperienceHost"],
                    &[("% Processor Time", ""), ("Thread Count", "")],
                ),
                object(
                    "Processor",
                    &["_Total", "0", "1"],
                    &[("% Processor Time", "busy"), ("Interrupts/sec", "")],
                ),
                object(
                    "Memory",
                    &[],
                    &[("Available MBytes", "physical memory"), ("Pages/sec", "")],
                ),
                object("PhysicalDisk", &["_Total"], &[("Disk Bytes/sec", "")]),
            ],
            ..Default::default()
        };
        Index::new(Arc::new(catalog))
    }

    fn top(query: &str) -> String {
        let hits = index().search(query);
        let hit = hits.first().expect(query);
        let instance = hit.instance.as_deref().unwrap_or("-");
        format!("{}/{instance}/{}", hit.object, hit.counter)
    }

    #[test]
    fn finds_counters_despite_typos_and_aliases() {
        let cpu = "Processor/_Total/% Processor Time";
        for query in [
            "cpu",
            "procesor time",
            "procesor tme",
            "tme procesor",
            "prcessor tim",
            "porcessor tiem",
            "proc time",
            "% Processor",
        ] {
            assert_eq!(top(query), cpu, "{query}");
        }
        assert_eq!(top("availble mbytes"), "Memory/-/Available MBytes");
        assert_eq!(top("ram"), "Memory/-/Available MBytes");
        assert_eq!(top("physical disk"), "PhysicalDisk/_Total/Disk Bytes/sec");
        assert_eq!(top(r"\Memory\Pages/sec"), "Memory/-/Pages/sec");
    }

    #[test]
    fn picks_the_named_instance() {
        assert_eq!(top("chrome thread"), "Process/chrome/Thread Count");
        assert_eq!(
            top("startmenu thread"),
            "Process/StartMenuExperienceHost/Thread Count"
        );
        assert_eq!(top("processor 1 interrupts"), "Processor/1/Interrupts/sec");
    }

    #[test]
    fn requires_every_word_to_match() {
        assert!(index().search("memory zebra").is_empty());
        assert!(!index().search("").is_empty(), "suggestions");
    }
}
