//! Windows' per-process loopback capture: the sound of one process and its children, as 32-bit
//! float stereo at the window's sample rate (docs/research/spotify-capture).

use std::mem::ManuallyDrop;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::Duration;

use windows::core::{implement, Interface, Ref, HRESULT};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::BLOB;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;

/// How long Windows may take to open the capture.
const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(5);
/// The capture buffer Windows keeps, in 100 ns units: room for the worker's slowest pass.
const BUFFER_DURATION: i64 = 2_000_000;

pub struct Capture {
    pub pid: u32,
    client: IAudioClient,
    reader: IAudioCaptureClient,
    event: HANDLE,
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

impl Capture {
    /// Starts capturing process `pid` and its children at `rate` frames a second.
    pub fn start(pid: u32, rate: u32) -> Result<Capture, String> {
        let failed = |e: windows::core::Error| format!("windows didn't open spotify's sound ({e})");
        unsafe {
            let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
                ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                    ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                        TargetProcessId: pid,
                        ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                    },
                },
            };
            // Never dropped: the crate's PROPVARIANT drop calls PropVariantClear, which would free
            // `params` as if Windows had allocated it.
            let mut blob = ManuallyDrop::new(PROPVARIANT::default());
            let inner = &mut *blob.Anonymous.Anonymous;
            inner.vt = VT_BLOB;
            inner.Anonymous.blob = BLOB {
                cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                pBlobData: &mut params as *mut _ as *mut u8,
            };
            let (done, wait) = sync_channel(1);
            let handler: IActivateAudioInterfaceCompletionHandler = Activated(done).into();
            let operation = ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*blob),
                &handler,
            )
            .map_err(|e| format!("spotify mode needs windows 11, or windows 10 build 20348 or later ({e})"))?;
            wait.recv_timeout(ACTIVATE_TIMEOUT)
                .map_err(|_| "windows didn't open spotify's sound in time".to_string())?;
            let mut result = HRESULT(0);
            let mut unknown = None;
            operation.GetActivateResult(&mut result, &mut unknown).map_err(failed)?;
            result.ok().map_err(failed)?;
            let client: IAudioClient = unknown.ok_or("windows opened no sound")?.cast().map_err(failed)?;

            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
                nChannels: 2,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                        | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    BUFFER_DURATION,
                    0,
                    &format,
                    None,
                )
                .map_err(failed)?;
            let event = CreateEventW(None, false, false, None).map_err(failed)?;
            let capture = Capture {
                pid,
                reader: match client.GetService::<IAudioCaptureClient>() {
                    Ok(reader) => reader,
                    Err(e) => {
                        let _ = CloseHandle(event);
                        return Err(failed(e));
                    }
                },
                client,
                event,
            };
            capture.client.SetEventHandle(event).map_err(failed)?;
            capture.client.Start().map_err(failed)?;
            Ok(capture)
        }
    }

    /// Waits up to `ms` for sound to arrive.
    pub fn wait(&self, ms: u32) {
        unsafe { WaitForSingleObject(self.event, ms) };
    }

    /// Appends all the sound waiting, interleaved stereo, to `out`. Returns, for each packet, its
    /// frame count and when its first frame was recorded (`clock::now` units).
    pub fn read(&self, out: &mut Vec<f32>) -> windows::core::Result<Vec<(usize, u64)>> {
        let mut packets = Vec::new();
        unsafe {
            while self.reader.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let mut frames = 0;
                let mut flags = 0;
                let mut recorded = 0;
                self.reader
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut recorded))?;
                let samples = frames as usize * 2;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    out.resize(out.len() + samples, 0.0);
                } else {
                    out.extend_from_slice(std::slice::from_raw_parts(data as *const f32, samples));
                }
                self.reader.ReleaseBuffer(frames)?;
                packets.push((frames as usize, recorded));
            }
        }
        Ok(packets)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.event);
        }
    }
}
