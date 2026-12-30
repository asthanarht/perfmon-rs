//! Background index of every counter available on this machine.

use std::sync::{Arc, Mutex, PoisonError};

use crossbeam_channel::{Sender, unbounded};

use crate::{
    path::CounterPath,
    pdh_engine::{PdhQuery, enum_object_items, enum_objects},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CounterInfo {
    pub name: String,
    /// Empty until descriptions load, or if the provider supplies none.
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectInfo {
    pub name: String,
    pub counters: Vec<CounterInfo>,
    pub instances: Vec<String>,
    pub multi_instance: bool,
}

impl ObjectInfo {
    /// The instance to use when the user has not picked one.
    pub fn default_instance(&self) -> Option<&str> {
        if !self.multi_instance {
            return None;
        }
        let total = self
            .instances
            .iter()
            .find(|i| i.eq_ignore_ascii_case("_Total"));
        Some(total.map_or("*", String::as_str))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    /// Changes whenever the contents do.
    pub revision: u64,
    pub objects: Vec<ObjectInfo>,
    pub loading: bool,
    pub descriptions_loaded: bool,
    pub error: Option<String>,
}

/// Loads the catalog on its own thread: names first, then descriptions, which
/// take longer because PDH only reveals them for counters added to a query.
pub struct CatalogLoader {
    shared: Arc<Mutex<Arc<Catalog>>>,
    refresh: Sender<()>,
}

impl CatalogLoader {
    pub fn spawn(on_update: impl Fn() + Send + 'static) -> Self {
        let initial = Catalog {
            loading: true,
            ..Default::default()
        };
        let shared = Arc::new(Mutex::new(Arc::new(initial)));
        let (refresh, requests) = unbounded();
        let _ = refresh.send(());
        let target = Arc::downgrade(&shared);
        std::thread::Builder::new()
            .name("perfmon-catalog".into())
            .spawn(move || {
                let mut revision = 0;
                // PDH scans on first use anyway.
                let mut rescan = false;
                while requests.recv().is_ok() {
                    while requests.try_recv().is_ok() {}
                    // Returns false once the loader has been dropped.
                    let mut publish = |mut catalog: Catalog| -> bool {
                        let Some(shared) = target.upgrade() else {
                            return false;
                        };
                        revision += 1;
                        catalog.revision = revision;
                        *shared.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(catalog);
                        on_update();
                        true
                    };
                    if !load(rescan, &mut publish) {
                        return;
                    }
                    rescan = true;
                }
            })
            .expect("the OS can start a thread");
        Self { shared, refresh }
    }

    pub fn get(&self) -> Arc<Catalog> {
        Arc::clone(&self.shared.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Rescans objects and instances.
    pub fn refresh(&self) {
        let _ = self.refresh.send(());
    }
}

fn load(rescan: bool, publish: &mut dyn FnMut(Catalog) -> bool) -> bool {
    let names = match enum_objects(rescan) {
        Ok(names) => names,
        Err(error) => {
            return publish(Catalog {
                error: Some(error.to_string()),
                ..Default::default()
            });
        }
    };
    let mut objects: Vec<ObjectInfo> = names
        .into_iter()
        .filter_map(|name| {
            // A broken provider should not hide every other object.
            let items = enum_object_items(&name).ok()?;
            Some(ObjectInfo {
                name,
                counters: items
                    .counters
                    .into_iter()
                    .map(|name| CounterInfo {
                        name,
                        description: String::new(),
                    })
                    .collect(),
                multi_instance: !items.instances.is_empty(),
                instances: items.instances,
            })
        })
        .collect();
    let named = Catalog {
        objects: objects.clone(),
        loading: true,
        ..Default::default()
    };
    if !publish(named) {
        return false;
    }
    objects.iter_mut().for_each(describe);
    publish(Catalog {
        objects,
        descriptions_loaded: true,
        ..Default::default()
    })
}

fn describe(object: &mut ObjectInfo) {
    let Ok(mut query) = PdhQuery::open() else {
        return;
    };
    for counter in &mut object.counters {
        // An object with no instances right now looks single-instance until
        // PDH accepts only the wildcard form of its path.
        let forms: &[Option<&str>] = if object.multi_instance {
            &[Some("*")]
        } else {
            &[None, Some("*")]
        };
        for &instance in forms {
            let path = CounterPath::new(&object.name, instance, &counter.name);
            if let Ok(id) = query.add(&path) {
                counter.description = query.description(id).unwrap_or_default();
                query.remove(id);
                object.multi_instance |= instance.is_some();
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn indexes_names_then_descriptions() {
        let start = Instant::now();
        let loader = CatalogLoader::spawn(|| ());
        let wait = |ready: &dyn Fn(&Catalog) -> bool| {
            while !ready(&loader.get()) {
                assert!(start.elapsed() < Duration::from_secs(180), "too slow");
                std::thread::sleep(Duration::from_millis(20));
            }
            loader.get()
        };
        let named = wait(&|c| !c.objects.is_empty());
        println!("names after {:?}", start.elapsed());
        assert!(named.error.is_none());
        let full = wait(&|c| c.descriptions_loaded);
        let counters: usize = full.objects.iter().map(|o| o.counters.len()).sum();
        println!(
            "{} objects, {counters} counters after {:?}",
            full.objects.len(),
            start.elapsed()
        );
        let find = |name: &str| full.objects.iter().find(|o| o.name == name).unwrap();
        let memory = find("Memory");
        assert!(!memory.multi_instance);
        let available = memory
            .counters
            .iter()
            .find(|c| c.name == "Available MBytes");
        assert!(!available.unwrap().description.is_empty());
        assert_eq!(find("Processor").default_instance(), Some("_Total"));
    }
}
