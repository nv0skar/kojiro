//! Dictation: the composer's microphone. Records the default input with cpal, then turns the
//! clip into text with the configured endpoint (`Settings.dictation.engine`, OpenAI's
//! `/audio/transcriptions` shape) or, without one on macOS, the on-device `SFSpeechRecognizer`.

use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{Context as _, Result, bail};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

/// What speech is sent as: 16 kHz mono, what speech models take.
const RATE: u32 = 16_000;

/// A recording in progress. Dropping it stops the microphone.
pub struct Recorder {
    _stream: cpal::Stream,
    buf: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    channels: usize,
    pub started: Instant,
}

impl Recorder {
    pub fn start() -> Result<Self> {
        ensure_usage("NSMicrophoneUsageDescription")?;
        let host = cpal::default_host();
        let dev = host.default_input_device().context("no microphone")?;
        let supported = dev.default_input_config().context("the microphone has no default format")?;
        let (rate, channels) = (supported.sample_rate().0, supported.channels() as usize);
        let buf: Arc<Mutex<Vec<f32>>> = Arc::default();
        let config = supported.config();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => input::<f32>(&dev, config, buf.clone())?,
            SampleFormat::I16 => input::<i16>(&dev, config, buf.clone())?,
            SampleFormat::I32 => input::<i32>(&dev, config, buf.clone())?,
            SampleFormat::U16 => input::<u16>(&dev, config, buf.clone())?,
            f => bail!("unsupported microphone format {f:?}"),
        };
        stream.play()?;
        Ok(Self { _stream: stream, buf, rate, channels, started: Instant::now() })
    }

    /// Stops and returns the clip as a 16 kHz mono WAV (`None` when under a quarter second).
    pub fn finish(self) -> Option<Vec<u8>> {
        let raw = std::mem::take(&mut *self.buf.lock().unwrap());
        drop(self._stream);
        let mono = kojiro_commons::dictate::mono(&raw, self.channels, self.rate, RATE);
        (mono.len() > RATE as usize / 4).then(|| kojiro_commons::dictate::wav(&mono, RATE))
    }
}

fn input<T: SizedSample + Send + 'static>(dev: &cpal::Device, config: cpal::StreamConfig, buf: Arc<Mutex<Vec<f32>>>) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    Ok(dev.build_input_stream(
        &config,
        move |data: &[T], _: &cpal::InputCallbackInfo| buf.lock().unwrap().extend(data.iter().map(|s| s.to_sample::<f32>())),
        |e| eprintln!("dictation: {e}"),
        None,
    )?)
}

/// The text of a clip: the endpoint when one is set, else the system's recognizer.
pub async fn transcribe(wav: Vec<u8>) -> Result<String> {
    let set = kojiro_commons::store::Settings::load();
    let lang = set.dictation.language.clone();
    match &set.dictation.endpoint(&set.providers) {
        Some(engine) => {
            let engine = engine.clone();
            // reqwest wants tokio: run it on the app's runtime.
            super::RT.spawn(async move { kojiro_commons::dictate::transcribe(&engine, wav, lang.as_deref()).await }).await?
        }
        None => apple::transcribe(wav, lang).await,
    }
}

/// macOS kills a process that uses the microphone or speech recognition without saying why in
/// its Info.plist: refuse instead (a binary run outside Kojiro.app has no Info.plist).
fn ensure_usage(key: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSBundle, NSString};
        let has = NSBundle::mainBundle().objectForInfoDictionaryKey(&NSString::from_str(key)).is_some();
        if !has {
            bail!("dictation works from Kojiro.app (this binary has no {key})");
        }
    }
    let _ = key;
    Ok(())
}

#[cfg(target_os = "macos")]
mod apple {
    use std::sync::Mutex;

    use anyhow::{Result, anyhow, bail};
    use block2::RcBlock;
    use objc2::{AllocAnyThread, rc::Retained};
    use objc2_foundation::{NSError, NSLocale, NSString, NSURL};
    use objc2_speech::{SFSpeechRecognitionResult, SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus, SFSpeechURLRecognitionRequest};

    /// Recognizes a WAV with `SFSpeechRecognizer`: on the device when it can, with punctuation.
    pub async fn transcribe(wav: Vec<u8>, lang: Option<String>) -> Result<String> {
        super::ensure_usage("NSSpeechRecognitionUsageDescription")?;
        let (tx, rx) = futures::channel::oneshot::channel::<Result<String>>();
        let tx = std::sync::Arc::new(Mutex::new(Some(tx)));
        let path = std::env::temp_dir().join(format!("kojiro-dictation-{}.wav", std::process::id()));
        std::fs::write(&path, wav)?;
        let path_s = path.to_string_lossy().into_owned();
        let send = move |r: Result<String>| {
            if let Some(tx) = tx.lock().unwrap().take() {
                tx.send(r).ok();
            }
        };
        let send2 = send.clone();
        let auth = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
            if status != SFSpeechRecognizerAuthorizationStatus::Authorized {
                return send2(Err(anyhow!("dictation needs Speech Recognition permission (System Settings › Privacy & Security)")));
            }
            if let Err(e) = recognize(&path_s, lang.as_deref(), send2.clone()) {
                send2(Err(e));
            }
        });
        unsafe { SFSpeechRecognizer::requestAuthorization(&auth) };
        let r = rx.await.unwrap_or_else(|_| Err(anyhow!("the recognizer went away")));
        std::fs::remove_file(&path).ok();
        r
    }

    fn recognize(path: &str, lang: Option<&str>, send: impl Fn(Result<String>) + Clone + 'static) -> Result<()> {
        unsafe {
            let recognizer: Retained<SFSpeechRecognizer> = match lang {
                Some(l) => SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &NSLocale::initWithLocaleIdentifier(NSLocale::alloc(), &NSString::from_str(l))),
                None => SFSpeechRecognizer::init(SFSpeechRecognizer::alloc()),
            }
            .ok_or_else(|| anyhow!("no speech recognizer for this language"))?;
            // Results on a queue of their own: the main queue may be busy (or blocked waiting).
            recognizer.setQueue(&objc2_foundation::NSOperationQueue::new());
            if !recognizer.isAvailable() {
                bail!("speech recognition isn't available right now");
            }
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let request = SFSpeechURLRecognitionRequest::initWithURL(SFSpeechURLRecognitionRequest::alloc(), &url);
            request.setShouldReportPartialResults(false);
            request.setAddsPunctuation(true);
            // Names the recognizer wouldn't guess.
            request.setContextualStrings(&objc2_foundation::NSArray::from_retained_slice(&[NSString::from_str("Kojiro"), NSString::from_str("Octobrain")]));
            if recognizer.supportsOnDeviceRecognition() {
                request.setRequiresOnDeviceRecognition(true);
            }
            // The recognizer must outlive its task: the handler keeps it until the result.
            let keep = Mutex::new(Some(recognizer.clone()));
            let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
                if let Some(e) = error.as_ref() {
                    keep.lock().unwrap().take();
                    return send(Err(anyhow!("speech recognition: {}", e.localizedDescription())));
                }
                if let Some(r) = result.as_ref()
                    && r.isFinal()
                {
                    keep.lock().unwrap().take();
                    send(Ok(r.bestTranscription().formattedString().to_string()));
                }
            });
            recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler);
        }
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
mod apple {
    pub async fn transcribe(_: Vec<u8>, _: Option<String>) -> anyhow::Result<String> {
        anyhow::bail!("set a transcription endpoint for dictation (Settings › Dictation)")
    }
}
