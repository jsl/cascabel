//! gpu_cuda: a narrow, handle-based CUDA driver adapter. Application code never sees a device
//! pointer; it holds `Device`, `Buffer` and `Module` values that carry C-side handle ids.
mod ffi;
use ffi::*;
use std::ffi::c_int;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuError {
    NoDriver,
    NoDevice,
    Handle,
    Size,
    Arg,
    Limit,
    Cuda(i32),
    /// The driver cannot load this PTX on this device: PTX ISA newer than the driver, target above the GPU's
    /// compute capability, or invalid PTX. Carries the raw CUresult; `jit_log()` has the driver's message.
    Ptx(i32),
    Unknown(i32),
}

fn check(rc: c_int) -> Result<(), GpuError> {
    match rc {
        RCU_OK => Ok(()),
        RCU_E_NO_DRIVER => Err(GpuError::NoDriver),
        RCU_E_NO_DEVICE => Err(GpuError::NoDevice),
        RCU_E_HANDLE => Err(GpuError::Handle),
        RCU_E_SIZE => Err(GpuError::Size),
        RCU_E_ARG => Err(GpuError::Arg),
        RCU_E_LIMIT => Err(GpuError::Limit),
        RCU_E_CUDA => Err(GpuError::Cuda(rcu_last_cuda_error())),
        RCU_E_PTX => Err(GpuError::Ptx(rcu_last_cuda_error())),
        other => Err(GpuError::Unknown(other)),
    }
}

/// The driver's JIT error log for the last module load (empty when it succeeded).
pub fn jit_log() -> String {
    let mut buf = vec![0u8; 4096];
    let n = rcu_last_jit_log(&mut buf);
    buf.truncate(n);
    String::from_utf8_lossy(&buf).to_string()
}

pub fn driver_version() -> Result<i32, GpuError> {
    let mut v: i32 = 0;
    check(rcu_driver_version(&mut v))?;
    Ok(v)
}

pub struct Device { id: u64 }
pub struct Buffer { id: u64, bytes: u64 }
pub struct Module { id: u64 }

pub struct DeviceInfo { pub name: String, pub cc_major: i32, pub cc_minor: i32, pub total_bytes: u64 }

impl Device {
    pub fn open(ordinal: i32) -> Result<Device, GpuError> {
        let mut id: u64 = 0;
        check(rcu_open(ordinal, &mut id))?;
        Ok(Device { id })
    }
    pub fn info(&self) -> Result<DeviceInfo, GpuError> {
        let mut name = vec![0u8; 256];
        let n = rcu_device_name(self.id, &mut name);
        name.truncate(n);
        let (mut a, mut b, mut t) = (0i32, 0i32, 0u64);
        check(rcu_device_info(self.id, &mut a, &mut b, &mut t))?;
        let text = match String::from_utf8(name) { Ok(s) => s, Err(_) => String::from("?") };
        Ok(DeviceInfo { name: text, cc_major: a, cc_minor: b, total_bytes: t })
    }
    pub fn alloc(&self, bytes: u64) -> Result<Buffer, GpuError> {
        let mut id: u64 = 0;
        check(rcu_buffer_alloc(self.id, bytes, &mut id))?;
        Ok(Buffer { id, bytes })
    }
    /// `ptx` must end with its only NUL byte.
    pub fn load_module(&self, ptx: &[u8]) -> Result<Module, GpuError> {
        let mut id: u64 = 0;
        check(rcu_module_load(self.id, ptx, &mut id))?;
        Ok(Module { id })
    }
    /// Releases the device's context and every buffer and module it still owns.
    pub fn close(self) -> Result<(), GpuError> { check(rcu_close(self.id)) }
    /// For tests of the C side's handle validation only.
    pub fn forged(id: u64) -> Device { Device { id } }
}

impl Buffer {
    pub fn len(&self) -> u64 { self.bytes }
    pub fn write(&self, offset: u64, src: &[u8]) -> Result<(), GpuError> { check(rcu_buffer_write(self.id, offset, src)) }
    pub fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), GpuError> { check(rcu_buffer_read(self.id, offset, dst)) }
    pub fn free(self) -> Result<(), GpuError> { check(rcu_buffer_free(self.id)) }
    pub fn forged(id: u64, bytes: u64) -> Buffer { Buffer { id, bytes } }
}

/// Interleaved BGR u8 (row stride in bytes) to planar RGB, on the device.
pub fn bgr_to_chw_rgb_u8(m: &Module, src: &Buffer, w: u32, h: u32, stride: u32, dst: &Buffer) -> Result<(), GpuError> {
    check(rcu_bgr_to_chw_rgb_u8(m.id, src.id, w, h, stride, dst.id))
}

/// Same layout change with out = fma(v, scale[c], bias[c]) in f32; scale and bias as f32 bits.
pub fn bgr_to_chw_rgb_f32(m: &Module, src: &Buffer, w: u32, h: u32, stride: u32, scale_bias_bits: &[u32], dst: &Buffer) -> Result<(), GpuError> {
    check(rcu_bgr_to_chw_rgb_f32(m.id, src.id, w, h, stride, scale_bias_bits, dst.id))
}
