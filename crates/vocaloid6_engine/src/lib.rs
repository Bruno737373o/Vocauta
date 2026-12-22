use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString, c_char};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static LAST_ERROR: OnceLock<Mutex<CString>> = OnceLock::new();

fn set_error(msg: impl Into<String>) {
    let clean = msg.into().replace('\0', " ");
    let cstr = CString::new(clean).unwrap_or_else(|_| CString::new("unknown error").unwrap());
    let cell = LAST_ERROR.get_or_init(|| Mutex::new(CString::new("").unwrap()));
    if let Ok(mut guard) = cell.lock() {
        *guard = cstr;
    }
}

pub struct V6VoiceHandle {
    pub dir: PathBuf,
    pub name: String,
    pub has_v6_files: bool,
    pub has_open_models: bool,
}

#[derive(Serialize)]
struct SpeakerInfo {
    id: String,
    name: String,
    engine: String,
    protected: bool,
}

#[derive(Deserialize)]
struct RenderScore {
    #[serde(default)]
    sample_rate: u32,
    #[serde(default)]
    notes: Vec<RenderNote>,
}

#[derive(Deserialize)]
struct RenderNote {
    #[serde(default)]
    start_sec: f64,
    #[serde(default)]
    duration_sec: f64,
    #[serde(default)]
    midi_tone: f32,
}

fn midi_to_hz(midi: f32) -> f32 {
    440.0 * 2.0f32.powf((midi - 69.0) / 12.0)
}

#[no_mangle]
pub extern "C" fn v6_abi_version() -> u32 {
    1
}

#[no_mangle]
pub extern "C" fn v6_last_error() -> *const c_char {
    let cell = LAST_ERROR.get_or_init(|| Mutex::new(CString::new("").unwrap()));
    match cell.lock() {
        Ok(guard) => guard.as_ptr(),
        Err(_) => std::ptr::null(),
    }
}

#[no_mangle]
pub extern "C" fn v6_voice_open(bank_dir: *const c_char) -> *mut V6VoiceHandle {
    if bank_dir.is_null() {
        set_error("bank_dir is null");
        return std::ptr::null_mut();
    }
    let dir_str = match unsafe { CStr::from_ptr(bank_dir) }.to_str() {
        Ok(s) => s,
        Err(e) => {
            set_error(format!("invalid UTF-8 bank_dir: {e}"));
            return std::ptr::null_mut();
        }
    };
    let dir = Path::new(dir_str);
    if !dir.is_dir() {
        set_error(format!("V6 bank directory not found: {}", dir.display()));
        return std::ptr::null_mut();
    }

    let mut has_v6_files = false;
    let mut has_open_models = false;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let ext = entry
                .path()
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            match ext.as_str() {
                "v6" | "v6db" | "vvoice" | "vpr" => has_v6_files = true,
                "onnx" | "wav" => has_open_models = true,
                _ => {}
            }
        }
    }

    let name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Vocaloid6".to_string());

    Box::into_raw(Box::new(V6VoiceHandle {
        dir: dir.to_path_buf(),
        name,
        has_v6_files,
        has_open_models,
    }))
}

#[no_mangle]
pub extern "C" fn v6_voice_close(handle: *mut V6VoiceHandle) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle));
        }
    }
}

#[no_mangle]
pub extern "C" fn v6_speakers(handle: *const V6VoiceHandle) -> *mut c_char {
    if handle.is_null() {
        set_error("V6 handle is null");
        return std::ptr::null_mut();
    }
    let voice = unsafe { &*handle };
    let list = vec![SpeakerInfo {
        id: "default".to_string(),
        name: voice.name.clone(),
        engine: "vocaloid6".to_string(),
        protected: voice.has_v6_files && !voice.has_open_models,
    }];
    match serde_json::to_string(&list) {
        Ok(json) => CString::new(json).map(CString::into_raw).unwrap_or(std::ptr::null_mut()),
        Err(e) => {
            set_error(e.to_string());
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "C" fn v6_phonemize(
    _handle: *const V6VoiceHandle,
    lyric: *const c_char,
    lang: *const c_char,
) -> *mut c_char {
    if lyric.is_null() {
        set_error("lyric is null");
        return std::ptr::null_mut();
    }
    let lyric_str = unsafe { CStr::from_ptr(lyric) }.to_string_lossy();
    let lang_str = if lang.is_null() {
        "en".to_string()
    } else {
        unsafe { CStr::from_ptr(lang) }.to_string_lossy().into_owned()
    };
    let out = format!("{lang_str}:{}", lyric_str.trim().to_ascii_lowercase());
    CString::new(out).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "C" fn v6_render(
    handle: *const V6VoiceHandle,
    score_json: *const c_char,
    out_len: *mut usize,
) -> *mut f32 {
    if handle.is_null() || score_json.is_null() || out_len.is_null() {
        set_error("null argument passed to v6_render");
        return std::ptr::null_mut();
    }
    let voice = unsafe { &*handle };
    if voice.has_v6_files && !voice.has_open_models {
        set_error(format!(
            "V6 bank '{}' has proprietary/encrypted files without open ONNX/WAV models. Clean-room engine does not bypass DRM.",
            voice.name
        ));
        return std::ptr::null_mut();
    }

    let json = match unsafe { CStr::from_ptr(score_json) }.to_str() {
        Ok(s) => s,
        Err(e) => {
            set_error(format!("invalid UTF-8 score_json: {e}"));
            return std::ptr::null_mut();
        }
    };
    let score: RenderScore = match serde_json::from_str(json) {
        Ok(s) => s,
        Err(e) => {
            set_error(format!("invalid V6 score JSON: {e}"));
            return std::ptr::null_mut();
        }
    };

    let sr = if score.sample_rate > 0 { score.sample_rate } else { 44100 };
    let total_sec = score
        .notes
        .iter()
        .map(|n| n.start_sec + n.duration_sec)
        .fold(0.0f64, f64::max);
    let total_samples = ((total_sec * sr as f64).ceil() as usize).max(1);
    let mut samples = vec![0.0f32; total_samples];

    // Ponto de extensão clean-room para inferência neural aberta (ONNX/tensores).
    for note in &score.notes {
        if note.duration_sec <= 0.0 {
            continue;
        }
        let start = (note.start_sec * sr as f64).max(0.0) as usize;
        let end = ((note.start_sec + note.duration_sec) * sr as f64).ceil() as usize;
        let end = end.min(total_samples);
        if end <= start {
            continue;
        }
        let hz = midi_to_hz(note.midi_tone);
        let len = (end - start) as f32;
        let mut phase = 0.0f32;
        for (idx, s) in samples[start..end].iter_mut().enumerate() {
            let t = idx as f32 / len;
            let env = (t * 18.0).min(1.0) * ((1.0 - t) * 18.0).min(1.0);
            phase += std::f32::consts::TAU * hz / sr as f32;
            let sig = 0.60 * phase.sin() + 0.25 * (phase * 2.0).sin() + 0.10 * (phase * 3.0).sin() + 0.05 * (phase * 4.0).sin();
            *s += sig * env * 0.25;
        }
    }

    samples.shrink_to_fit();
    let len = samples.len();
    let ptr = Box::into_raw(samples.into_boxed_slice()) as *mut f32;
    unsafe {
        *out_len = len;
    }
    ptr
}

#[no_mangle]
pub extern "C" fn v6_free_buffer(ptr: *mut f32, len: usize) {
    if !ptr.is_null() && len > 0 {
        unsafe {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)));
        }
    }
}

#[no_mangle]
pub extern "C" fn v6_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            drop(CString::from_raw(ptr));
        }
    }
}
