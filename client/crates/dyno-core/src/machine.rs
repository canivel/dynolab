//! Processor, memory and NVIDIA GPU use, for the Models and Performance screens.
use nvml_wrapper::{Nvml, enum_wrappers::device::TemperatureSensor};
use serde::Serialize;
use sysinfo::System;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Gpu { pub id: Option<String>, pub name: String, pub use_percent: u32, pub memory_used: u64, pub memory_total: u64, pub watts: Option<f64>, pub watts_limit: Option<f64>, pub celsius: Option<u32> }

#[derive(Debug, Clone, Default, Serialize)]
pub struct Sample { pub cpu: String, pub threads: usize, pub cpu_percent: f32, pub memory_used: u64, pub memory_total: u64, pub gpus: Vec<Gpu> }

pub struct Machine { system: Option<System>, nvml: Option<Nvml> }

impl Default for Machine {
    fn default() -> Self {
        Machine { system: System::new().ok(), nvml: Nvml::init().ok() }
    }
}

impl Machine {
    pub fn sample(&mut self) -> Sample {
        let gpus = self.nvml.iter().flat_map(|n| (0..n.device_count().unwrap_or(0)).filter_map(|i| {
            let d = n.device_by_index(i).ok()?;
            let m = d.memory_info().ok()?;
            Some(Gpu { id: d.uuid().ok(), name: d.name().unwrap_or_default(), use_percent: d.utilization_rates().map(|u| u.gpu).unwrap_or(0), memory_used: m.used, memory_total: m.total,
                watts: d.power_usage().ok().map(|w| f64::from(w) / 1000.0), watts_limit: d.enforced_power_limit().ok().map(|w| f64::from(w) / 1000.0),
                celsius: d.temperature(TemperatureSensor::Gpu).ok() })
        })).collect();
        let Some(system) = &mut self.system else { return Sample { gpus, ..Default::default() } };
        system.refresh_cpu_all();
        system.refresh_memory();
        let cpus = system.cpus();
        Sample { cpu: cpus.first().map(|c| c.brand().trim().to_string()).unwrap_or_default(), threads: cpus.len(), cpu_percent: system.global_cpu_usage(),
            memory_used: system.used_memory(), memory_total: system.total_memory(), gpus }
    }
}
