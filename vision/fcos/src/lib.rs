//! fcos_native: an FCOS detector engine (ONNX Runtime CUDA EP + a PTX preprocessing kernel + a C postprocess) as a
//! handle. Native adapter: not pure, not proved; see ../c and TRUST.md. Rattle sees only handle ids, slices and bits.
mod ffi;
use ffi::*;
use std::ffi::c_int;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetError {
    Arg,
    Size,
    Handle,
    Limit,
    Cuda(String),
    Runtime(String),
    Unknown(i32),
}

fn last_error() -> String {
    let mut buf = vec![0u8; 512];
    let n = fdr_last_error(&mut buf);
    buf.truncate(n);
    String::from_utf8_lossy(&buf).to_string()
}

fn err(rc: c_int) -> DetError {
    match rc {
        FDE_E_ARG => DetError::Arg,
        FDE_E_SIZE => DetError::Size,
        FDE_E_HANDLE => DetError::Handle,
        FDE_E_LIMIT => DetError::Limit,
        FDE_E_CUDA => DetError::Cuda(last_error()),
        FDE_E_RUNTIME => DetError::Runtime(last_error()),
        other => DetError::Unknown(other),
    }
}

/// One detection; coordinates and score are f32 bit patterns exactly as the engine produced them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    pub x1: u32,
    pub y1: u32,
    pub x2: u32,
    pub y2: u32,
    pub score: u32,
    pub label: i32,
}

/// Per-stage nanoseconds of the last detect: host copy, h2d+preprocess, ORT run, postprocess, total.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub ns: [u64; 5],
}

pub struct Engine {
    id: u64,
    max_w: i32,
    max_h: i32,
}

pub const MAX_DETECTIONS: usize = 100;

impl Engine {
    /// `model_path`: an ONNX file (no NUL inside). `ptx`: the preprocessing kernels (one trailing NUL is added).
    pub fn open(model_path: &str, ptx: &[u8], max_w: i32, max_h: i32, gpu_mem_mb: i32) -> Result<Engine, DetError> {
        if model_path.as_bytes().iter().any(|b| *b == 0) || ptx.iter().any(|b| *b == 0) {
            return Err(DetError::Arg);
        }
        let mut path = model_path.as_bytes().to_vec();
        path.push(0);
        let mut text = ptx.to_vec();
        text.push(0);
        let mut id: u64 = 0;
        let rc = fdr_open(&path, &text, max_w, max_h, gpu_mem_mb, &mut id);
        if rc != 0 {
            return Err(err(rc));
        }
        Ok(Engine { id, max_w, max_h })
    }

    /// Detects on one packed or strided BGR u8 frame. `thresh_bits`: the f32 score threshold's bits.
    pub fn detect(&self, frame: &[u8], w: i32, h: i32, stride: i32, thresh_bits: u32) -> Result<Vec<Detection>, DetError> {
        if w < 1 || h < 1 || w > self.max_w || h > self.max_h {
            return Err(DetError::Size);
        }
        let mut out = vec![0u32; MAX_DETECTIONS * 5];
        let mut labels = vec![0i32; MAX_DETECTIONS];
        let n = fdr_detect(self.id, frame, w, h, stride, thresh_bits, &mut out, &mut labels);
        if n < 0 {
            return Err(err(n));
        }
        let mut dets = Vec::new();
        for j in 0..(n as usize) {
            let Some(l) = labels.get(j) else { return Err(DetError::Size) };
            let base = j * 5;
            let (Some(a), Some(b), Some(c), Some(d), Some(s)) =
                (out.get(base), out.get(base + 1), out.get(base + 2), out.get(base + 3), out.get(base + 4))
            else {
                return Err(DetError::Size);
            };
            dets.push(Detection { x1: *a, y1: *b, x2: *c, y2: *d, score: *s, label: *l });
        }
        Ok(dets)
    }

    pub fn last_timing(&self) -> Result<Timing, DetError> {
        let mut ns = [0u64; 5];
        let rc = fdr_last_timing_ns(self.id, &mut ns);
        if rc != 0 {
            return Err(err(rc));
        }
        Ok(Timing { ns })
    }

    /// Closes the engine; a second close of the same id is refused by the engine (Handle).
    pub fn close(self) -> Result<(), DetError> {
        let rc = fdr_close(self.id);
        if rc != 0 {
            return Err(err(rc));
        }
        Ok(())
    }

    /// For misuse tests only: an engine value carrying an arbitrary id.
    pub fn forged(id: u64) -> Engine {
        Engine { id, max_w: 1920, max_h: 1080 }
    }
}
