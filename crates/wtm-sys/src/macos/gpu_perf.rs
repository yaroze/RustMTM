//! A GPU's temperature, from the System Management Controller.

/// A GPU's state; each value is `None` when the driver does not report it.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GpuPerf {
    /// Degrees Celsius.
    pub temperature: Option<f32>,
    /// The highest temperature the GPU is rated for, in degrees Celsius.
    pub temperature_max: Option<f32>,
    /// Fan speed in RPM; 0 when the fans are stopped.
    pub fan_rpm: Option<u32>,
    /// Current memory clock in MHz.
    pub memory_mhz: Option<u32>,
    /// Highest memory clock in MHz.
    pub memory_max_mhz: Option<u32>,
}

/// The state of the built-in GPU: the hottest of its sensors.
pub fn read(_luid: &str) -> Option<GpuPerf> {
    let hottest = crate::smc::temperatures(|key| key.starts_with(b"Tg") || key.starts_with(b"TG"))
        .into_iter()
        .map(|(_, t)| t)
        .reduce(f64::max)?;
    Some(GpuPerf {
        temperature: Some(hottest as f32),
        ..Default::default()
    })
}
