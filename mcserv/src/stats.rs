//! Measures the machine the server runs on. A container sees the whole machine's processor and memory.

use std::collections::VecDeque;
use std::fs;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// One sample every two seconds, for five minutes.
pub const HISTORY: usize = 150;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    /// Processor use in percent, oldest first.
    pub cpu: VecDeque<f32>,
    /// Memory in use on the whole machine, in bytes.
    pub memory: VecDeque<u64>,
    /// Memory the Minecraft server uses, in bytes.
    pub server_memory: VecDeque<u64>,
    pub memory_total: u64,
    pub cores: Vec<f32>,
    pub temperature: Option<f32>,
    /// Bytes per second.
    pub download: f64,
    pub upload: f64,
    pub disk_total: u64,
    pub disk_free: u64,
    pub worlds_size: u64,
    pub backups_size: u64,
    pub processor: String,
    pub system: String,
    pub machine_uptime: u64,
    /// How long the average tick takes in milliseconds, for versions that report it.
    pub tick_time: Option<f32>,
    pub ticks_per_second: Option<f32>,
}

#[derive(Default)]
pub struct Sampler {
    cores: Vec<(u64, u64)>,
    traffic: Option<(Instant, u64, u64)>,
}

impl Sampler {
    /// Adds a measurement. The first one after starting has nothing to compare to yet.
    pub fn sample(&mut self, stats: &mut Stats, server: Option<u32>) {
        let read = |path: &str| fs::read_to_string(path).unwrap_or_default();

        let cores = parse_cores(&read("/proc/stat"));
        if self.cores.len() == cores.len() && !cores.is_empty() {
            let usage: Vec<f32> = cores.iter().zip(&self.cores).map(|(new, old)| usage(*new, *old)).collect();
            push(&mut stats.cpu, usage[0]);
            stats.cores = usage[1..].to_vec();
        }
        self.cores = cores;

        let memory = read("/proc/meminfo");
        let kilobytes = |key: &str| field(&memory, key).unwrap_or(0) * 1024;
        stats.memory_total = kilobytes("MemTotal:");
        push(&mut stats.memory, stats.memory_total.saturating_sub(kilobytes("MemAvailable:")));
        let used = server.and_then(|pid| field(&read(&format!("/proc/{pid}/status")), "VmRSS:")).unwrap_or(0) * 1024;
        push(&mut stats.server_memory, used);

        let (received, sent) = parse_traffic(&read("/proc/net/dev"));
        let now = Instant::now();
        if let Some((then, old_received, old_sent)) = self.traffic {
            let seconds = now.duration_since(then).as_secs_f64().max(0.1);
            stats.download = received.saturating_sub(old_received) as f64 / seconds;
            stats.upload = sent.saturating_sub(old_sent) as f64 / seconds;
        }
        self.traffic = Some((now, received, sent));

        stats.temperature = temperature();
        stats.machine_uptime = read("/proc/uptime").split('.').next().and_then(|text| text.parse().ok()).unwrap_or(0);
        if stats.processor.is_empty() {
            stats.processor = processor_name();
            let kernel = read("/proc/sys/kernel/osrelease");
            stats.system = format!("Linux {} ({})", kernel.trim(), std::env::consts::ARCH);
        }
    }
}

fn push<T>(history: &mut VecDeque<T>, value: T) {
    history.push_back(value);
    if history.len() > HISTORY {
        history.pop_front();
    }
}

/// Returns the busy and total time of the whole processor, then of each core.
fn parse_cores(stat: &str) -> Vec<(u64, u64)> {
    stat.lines()
        .take_while(|line| line.starts_with("cpu"))
        .map(|line| {
            // The last two columns, time spent on guests, are already part of the first two
            let times: Vec<u64> = line.split_whitespace().skip(1).take(8).filter_map(|time| time.parse().ok()).collect();
            let total: u64 = times.iter().sum();
            let idle: u64 = times.iter().skip(3).take(2).sum();
            (total - idle, total)
        })
        .collect()
}

fn usage(new: (u64, u64), old: (u64, u64)) -> f32 {
    let (busy, total) = (new.0.saturating_sub(old.0), new.1.saturating_sub(old.1));
    if total == 0 { 0.0 } else { (busy as f32 / total as f32 * 100.0).min(100.0) }
}

fn field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| line.strip_prefix(key))?.split_whitespace().next()?.parse().ok()
}

fn parse_traffic(text: &str) -> (u64, u64) {
    let interfaces = text.lines().filter_map(|line| line.split_once(':')).filter(|(name, _)| name.trim() != "lo");
    interfaces.fold((0, 0), |(received, sent), (_, numbers)| {
        let numbers: Vec<u64> = numbers.split_whitespace().filter_map(|number| number.parse().ok()).collect();
        (received + numbers.first().unwrap_or(&0), sent + numbers.get(8).unwrap_or(&0))
    })
}

/// Looks for the processor's own sensor: a thermal zone on a Raspberry Pi, a hwmon chip on a PC.
fn temperature() -> Option<f32> {
    let named = |root: &str, name_file: &str, names: &[&str]| {
        fs::read_dir(root).ok()?.flatten().map(|entry| entry.path()).find(|path| {
            fs::read_to_string(path.join(name_file)).is_ok_and(|name| names.contains(&name.trim()))
        })
    };
    let zone = named("/sys/class/thermal", "type", &["cpu-thermal", "x86_pkg_temp", "soc_thermal"]).map(|path| path.join("temp"));
    let chip = || {
        named("/sys/class/hwmon", "name", &["coretemp", "k10temp", "zenpower", "cpu_thermal"])
            .map(|path| path.join("temp1_input"))
    };
    let degrees: f32 = fs::read_to_string(zone.or_else(chip)?).ok()?.trim().parse().ok()?;
    Some(degrees / 1000.0).filter(|degrees| (1.0..150.0).contains(degrees))
}

fn processor_name() -> String {
    let info = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let value = |key: &str| {
        let (_, value) = info.lines().find(|line| line.starts_with(key))?.split_once(':')?;
        Some(value.trim().to_string())
    };
    let model = fs::read_to_string("/proc/device-tree/model").ok().map(|model| model.trim_end_matches('\0').to_string());
    value("model name").or(model).or_else(|| value("Model")).unwrap_or_else(|| "Unknown processor".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_use_is_the_share_of_busy_time() {
        let before = parse_cores("cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 100 0 100 700 100 0 0 0 0 0\nintr 5\n");
        let after = parse_cores("cpu  150 0 150 750 150 0 0 0 0 0\ncpu0 100 0 100 700 100 0 0 0 0 0\nintr 5\n");
        assert_eq!(before.len(), 2);
        assert_eq!(usage(after[0], before[0]), 50.0);
        assert_eq!(usage(after[1], before[1]), 0.0);
    }

    #[test]
    fn traffic_leaves_out_the_loopback() {
        let text = "Inter-|   Receive\n face |bytes\n    lo: 9 0 0 0 0 0 0 0 9 0\n  eth0: 100 1 0 0 0 0 0 0 50 1 0\n";
        assert_eq!(parse_traffic(text), (100, 50));
    }

    #[test]
    fn sampling_works_here() {
        let (mut sampler, mut stats) = (Sampler::default(), Stats::default());
        (0..2).for_each(|_| sampler.sample(&mut stats, Some(std::process::id())));
        assert!(stats.memory_total > 0 && stats.server_memory[0] > 0);
        assert_eq!(stats.cpu.len(), 1);
    }
}
