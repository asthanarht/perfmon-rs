use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

/// A PDH counter path: `\\machine\Object(Instance)\Counter`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CounterPath {
    pub machine: Option<String>,
    pub object: String,
    pub instance: Option<String>,
    pub counter: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid counter path `{0}`; expected \\Object(Instance)\\Counter")]
pub struct ParsePathError(String);

impl CounterPath {
    pub fn new(object: &str, instance: Option<&str>, counter: &str) -> Self {
        Self {
            machine: None,
            object: object.to_owned(),
            instance: instance.map(str::to_owned),
            counter: counter.to_owned(),
        }
    }

    pub fn is_wildcard(&self) -> bool {
        self.instance.as_deref().is_some_and(|i| i.contains('*'))
    }

    pub fn with_instance(&self, instance: &str) -> Self {
        Self {
            instance: Some(instance.to_owned()),
            ..self.clone()
        }
    }

    /// PDH treats paths case-insensitively, so identity comparisons must too.
    pub fn key(&self) -> String {
        self.to_string().to_lowercase()
    }
}

impl fmt::Display for CounterPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(machine) = &self.machine {
            write!(f, "\\\\{machine}")?;
        }
        write!(f, "\\{}", self.object)?;
        if let Some(instance) = &self.instance {
            write!(f, "({instance})")?;
        }
        write!(f, "\\{}", self.counter)
    }
}

impl FromStr for CounterPath {
    type Err = ParsePathError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParsePathError(s.to_owned());
        let trimmed = s.trim();
        let (machine, rest) = match trimmed.strip_prefix("\\\\") {
            Some(remote) => {
                let (machine, rest) = remote.split_once('\\').ok_or_else(err)?;
                (Some(machine.to_owned()), rest)
            }
            None => (None, trimmed.strip_prefix('\\').ok_or_else(err)?),
        };
        let slash = rest.find('\\').ok_or_else(err)?;
        let (object, instance, counter) = match rest.find('(') {
            Some(open) if open < slash => {
                // Instance names may themselves contain parentheses or backslashes.
                let close = rest.rfind(")\\").filter(|c| *c > open).ok_or_else(err)?;
                (
                    &rest[..open],
                    Some(&rest[open + 1..close]),
                    &rest[close + 2..],
                )
            }
            _ => (&rest[..slash], None, &rest[slash + 1..]),
        };
        if object.is_empty() || counter.is_empty() || machine.as_deref() == Some("") {
            return Err(err());
        }
        Ok(Self {
            machine,
            object: object.to_owned(),
            instance: instance.map(str::to_owned),
            counter: counter.to_owned(),
        })
    }
}

impl TryFrom<String> for CounterPath {
    type Error = ParsePathError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<CounterPath> for String {
    fn from(value: CounterPath) -> Self {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_awkward_paths() {
        for text in [
            r"\Memory\Available MBytes",
            r"\Processor(_Total)\% Processor Time",
            r"\\HOST\PhysicalDisk(0 C:)\Avg. Disk sec/Read",
            r"\Network Interface(Intel[R] (LAN) #2)\Bytes Total/sec",
            r"\Memory\Pages (hard)/sec",
        ] {
            assert_eq!(text.parse::<CounterPath>().unwrap().to_string(), text);
        }
        let nested: CounterPath = r"\Obj(a (b)\c)\Count".parse().unwrap();
        assert_eq!(nested.instance.as_deref(), Some(r"a (b)\c"));
    }

    #[test]
    fn rejects_malformed_paths() {
        for text in ["", "Memory", r"\Memory", r"\Memory\", r"\\HOST", r"\P(x\c"] {
            assert!(text.parse::<CounterPath>().is_err(), "{text}");
        }
    }
}
