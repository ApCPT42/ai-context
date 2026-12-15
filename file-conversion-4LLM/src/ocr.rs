//! Local OCR for pages without a text layer.
//!
//! Windows 10 and Windows 11 include the OCR engine and language packs. The
//! app uses the installed packs and never downloads a model. The caller
//! chooses Indonesian or English; the user profile default is not used.

#[cfg(windows)]
pub(crate) use windows_impl::{Recognizer, installed_packs};

#[cfg(windows)]
pub(crate) use windows_impl::ensure_apartment as ensure_winrt_apartment;

#[cfg(not(windows))]
pub(crate) use fallback::{Recognizer, installed_packs};

#[cfg(windows)]
mod windows_impl {
    use std::path::Path;
    use std::sync::Mutex;

    use crate::manifest::{OcrLanguage, OcrPack};
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::core::HSTRING;
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::System::WinRT::{
        RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
    };

    /// The Windows OCR engine is not safe for concurrent calls.
    static OCR_LOCK: Mutex<()> = Mutex::new(());

    thread_local! {
        static APARTMENT: Apartment = Apartment::initialize();
    }

    struct Apartment(bool);

    impl Apartment {
        fn initialize() -> Self {
            Self(unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() })
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    RoUninitialize();
                }
            }
        }
    }

    pub(crate) fn ensure_apartment() {
        APARTMENT.with(|_| ());
    }

    /// One OCR engine from the installed Windows language packs.
    pub(crate) struct Recognizer {
        engine: OcrEngine,
        language: String,
    }

    impl Recognizer {
        pub(crate) fn new(language: OcrLanguage) -> Option<Self> {
            // WinRT needs an initialized apartment on every thread that uses it.
            // Conversion runs on blocking worker threads and test threads.
            ensure_apartment();
            let _guard = OCR_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let engine = engine(language)?;
            let language = engine
                .RecognizerLanguage()
                .ok()
                .and_then(|language| language.LanguageTag().ok())
                .map(|tag| tag.to_string_lossy())
                .unwrap_or_else(|| "unknown".to_string());
            Some(Self { engine, language })
        }

        pub(crate) fn language(&self) -> &str {
            &self.language
        }

        pub(crate) fn recognize(
            &self,
            rgba: &[u8],
            width: u32,
            height: u32,
        ) -> Result<String, String> {
            let _guard = OCR_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if width == 0 || height == 0 {
                return Err("the page bitmap has no pixels".to_string());
            }
            let expected = width as usize * height as usize * 4;
            if rgba.len() != expected {
                return Err("the page bitmap has an unexpected size".to_string());
            }
            let maximum = OcrEngine::MaxImageDimension().unwrap_or(10_000);
            if width > maximum || height > maximum {
                return Err(format!(
                    "the page bitmap is larger than the Windows OCR limit ({maximum} px)"
                ));
            }

            // PDFium gives RGBA. Windows OCR expects BGRA.
            let mut bgra = Vec::with_capacity(rgba.len());
            for pixel in rgba.chunks_exact(4) {
                bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }

            let writer = DataWriter::new().map_err(describe)?;
            writer.WriteBytes(&bgra).map_err(describe)?;
            let buffer = writer.DetachBuffer().map_err(describe)?;
            let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
                &buffer,
                BitmapPixelFormat::Bgra8,
                width as i32,
                height as i32,
            )
            .map_err(describe)?;
            let result = self
                .engine
                .RecognizeAsync(&bitmap)
                .map_err(describe)?
                .get()
                .map_err(describe)?;
            result.Text().map(|text| text.to_string_lossy()).map_err(describe)
        }
    }

    fn engine(wanted: OcrLanguage) -> Option<OcrEngine> {
        for tag in wanted.tags() {
            if !pack_installed(tag) {
                continue;
            }
            let Ok(language) = Language::CreateLanguage(&HSTRING::from(*tag)) else {
                continue;
            };
            if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&language) {
                return Some(engine);
            }
        }
        None
    }

    /// Windows OCR packs found in the installed language folders.
    pub(crate) fn installed_packs() -> Vec<OcrPack> {
        let mut packs = Vec::new();
        for language in OcrLanguage::ALL {
            for tag in language.tags() {
                if pack_installed(tag) {
                    packs.push(OcrPack {
                        language,
                        tag: (*tag).to_string(),
                    });
                }
            }
        }
        packs
    }

    /// Windows OCR packs live in `%WINDIR%\OCR\<language-tag>`. Checking the
    /// folder avoids an unstable repeated language-list call.
    fn pack_installed(tag: &str) -> bool {
        let Some(windir) = std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
        else {
            return false;
        };
        Path::new(&windir).join("OCR").join(tag).is_dir()
    }

    fn describe(error: impl std::fmt::Display) -> String {
        let message = error.to_string().split_whitespace().collect::<Vec<_>>().join(" ");
        if message.chars().count() > 200 {
            let short: String = message.chars().take(200).collect();
            format!("{short}...")
        } else {
            message
        }
    }
}

#[cfg(not(windows))]
mod fallback {
    use crate::manifest::{OcrLanguage, OcrPack};

    pub(crate) fn installed_packs() -> Vec<OcrPack> {
        Vec::new()
    }

    /// OCR is not available outside Windows in this build.
    pub(crate) struct Recognizer;

    impl Recognizer {
        pub(crate) fn new(_language: OcrLanguage) -> Option<Self> {
            None
        }

        pub(crate) fn language(&self) -> &str {
            "unsupported"
        }

        pub(crate) fn recognize(
            &self,
            _rgba: &[u8],
            _width: u32,
            _height: u32,
        ) -> Result<String, String> {
            Err("Windows OCR is only available on Windows".to_string())
        }
    }
}
