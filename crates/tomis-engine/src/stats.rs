//! What a container uses, measured over time.

use bollard::models::{ContainerBlkioStatEntry, ContainerStatsResponse};
use jiff::Timestamp;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// Seconds since 1970.
    pub time: i64,
    /// In bytes.
    pub memory: u64,
    /// `None` if it may use all there is and the engine doesn't say how much.
    pub memory_limit: Option<u64>,
    /// Needs two measurements, so the first has none.
    pub rates: Option<Rates>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rates {
    /// In percent of one core, so two busy cores are 200.
    pub cpu: f64,
    /// In bytes per second, like the rest.
    pub received: f64,
    pub sent: f64,
    pub read: f64,
    pub written: f64,
}

/// The counters of one measurement. They only go up.
#[derive(Clone, Copy)]
struct Counters {
    time: Timestamp,
    /// In nanoseconds.
    cpu: u64,
    received: u64,
    sent: u64,
    read: u64,
    written: u64,
}

impl Counters {
    fn rates_since(&self, earlier: &Self) -> Option<Rates> {
        let seconds = (self.time.as_nanosecond() - earlier.time.as_nanosecond()) as f64 / 1e9;
        // Too short a time makes for wild numbers.
        if seconds < 0.1 {
            return None;
        }
        // A restart sets the counters back to zero.
        let rate = |now: u64, before: u64| now.saturating_sub(before) as f64 / seconds;
        Some(Rates {
            cpu: rate(self.cpu, earlier.cpu) / 1e9 * 100.,
            received: rate(self.received, earlier.received),
            sent: rate(self.sent, earlier.sent),
            read: rate(self.read, earlier.read),
            written: rate(self.written, earlier.written),
        })
    }
}

/// Turns the engine's counters into rates.
#[derive(Default)]
pub(crate) struct Meter {
    last: Option<Counters>,
}

impl Meter {
    /// Returns nothing for a container that isn't running.
    pub(crate) fn measure(&mut self, stats: ContainerStatsResponse) -> Option<Usage> {
        // Docker sends the year 1 and no numbers once it has stopped.
        let time: Timestamp = stats.read?.parse().ok()?;
        if time.as_second() <= 0 {
            return None;
        }
        let networks = stats.networks.unwrap_or_default();
        let disk = stats
            .blkio_stats
            .and_then(|stats| stats.io_service_bytes_recursive)
            .unwrap_or_default();
        let counters = Counters {
            time,
            cpu: stats
                .cpu_stats
                .and_then(|stats| stats.cpu_usage?.total_usage)
                .unwrap_or_default(),
            received: networks.values().filter_map(|net| net.rx_bytes).sum(),
            sent: networks.values().filter_map(|net| net.tx_bytes).sum(),
            read: sum(&disk, "read"),
            written: sum(&disk, "write"),
        };
        let rates = match &self.last {
            Some(last) => counters.rates_since(last),
            None => None,
        };
        self.last = Some(counters);

        let memory = stats.memory_stats.unwrap_or_default();
        // Files the system keeps in memory while there's room aren't what the
        // container needs. Docker's own tools leave them out as well.
        let cache = memory.stats.as_ref().and_then(|stats| {
            stats
                .get("inactive_file")
                .or_else(|| stats.get("total_inactive_file"))
        });
        Some(Usage {
            time: time.as_second(),
            memory: memory
                .usage
                .unwrap_or_default()
                .saturating_sub(cache.copied().unwrap_or_default()),
            memory_limit: memory
                .limit
                .filter(|limit| (1..u64::MAX / 2).contains(limit)),
            rates,
        })
    }
}

fn sum(entries: &[ContainerBlkioStatEntry], operation: &str) -> u64 {
    entries
        .iter()
        .filter(|entry| {
            entry
                .op
                .as_deref()
                .is_some_and(|op| op.eq_ignore_ascii_case(operation))
        })
        .filter_map(|entry| entry.value)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(json: &str) -> ContainerStatsResponse {
        serde_json::from_str(json).expect("valid stats")
    }

    #[test]
    fn rates_come_from_two_measurements() {
        let mut meter = Meter::default();
        let first = meter
            .measure(stats(
                r#"{"read":"2026-12-30T01:04:18.0+01:00",
                    "cpu_stats":{"cpu_usage":{"total_usage":1000000000}},
                    "memory_stats":{"usage":500,"limit":1000},
                    "networks":{"eth0":{"rx_bytes":100,"tx_bytes":10}},
                    "blkio_stats":{"io_service_bytes_recursive":[{"op":"Write","value":50}]}}"#,
            ))
            .expect("running");
        assert_eq!(first.rates, None);
        assert_eq!((first.memory, first.memory_limit), (500, Some(1000)));

        let second = meter
            .measure(stats(
                r#"{"read":"2026-12-30T01:04:23.0+01:00",
                    "cpu_stats":{"cpu_usage":{"total_usage":3500000000}},
                    "networks":{"eth0":{"rx_bytes":600,"tx_bytes":10},"eth1":{"rx_bytes":500}},
                    "blkio_stats":{"io_service_bytes_recursive":[
                        {"op":"read","value":0},{"op":"write","value":100}]}}"#,
            ))
            .expect("running");
        assert_eq!(second.time - first.time, 5);
        assert_eq!(
            second.rates,
            Some(Rates {
                cpu: 50.,
                received: 200.,
                sent: 0.,
                read: 0.,
                written: 10.
            })
        );
    }

    #[test]
    fn the_file_cache_does_not_count_as_used() {
        let usage = Meter::default().measure(stats(
            r#"{"read":"2026-12-30T01:04:18Z",
                "memory_stats":{"usage":500,"stats":{"inactive_file":200},"limit":18446744073709551615}}"#,
        ));
        let usage = usage.expect("running");
        assert_eq!((usage.memory, usage.memory_limit), (300, None));
    }

    #[test]
    fn a_stopped_container_has_no_usage() {
        let stopped = stats(r#"{"read":"0001-01-01T00:00:00Z","memory_stats":{}}"#);
        assert_eq!(Meter::default().measure(stopped), None);
    }
}
