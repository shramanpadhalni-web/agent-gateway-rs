//! Prometheus counters, rendered by hand: no metrics crate, nothing hidden.
//!
//! Label values come from configuration (key ids, model and provider names),
//! never from request bodies, so cardinality stays bounded.

use std::collections::BTreeMap;
use std::sync::Mutex;

#[derive(Default)]
pub struct Metrics {
    series: Mutex<BTreeMap<String, f64>>,
}

impl Metrics {
    pub fn add(&self, name: &str, labels: &[(&str, &str)], v: f64) {
        let mut key = name.to_string();
        if !labels.is_empty() {
            key.push('{');
            for (i, (k, val)) in labels.iter().enumerate() {
                if i > 0 {
                    key.push(',');
                }
                key.push_str(k);
                key.push_str("=\"");
                key.push_str(&val.replace('\\', "\\\\").replace('"', "\\\""));
                key.push('"');
            }
            key.push('}');
        }
        let mut s = self.series.lock().unwrap_or_else(|e| e.into_inner());
        *s.entry(key).or_insert(0.0) += v;
    }

    pub fn render(&self) -> String {
        let s = self.series.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = String::new();
        let mut last = "";
        for (k, v) in s.iter() {
            let name = k.split('{').next().unwrap_or(k);
            if name != last {
                out.push_str(&format!("# TYPE {name} counter\n"));
                last = name;
            }
            out.push_str(&format!("{k} {v}\n"));
        }
        out
    }
}
