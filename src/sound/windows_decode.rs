//! Windows' own decoders (Media Foundation), for a file Symphonia can't read: HE-AAC above all,
//! which the old window played and Symphonia has no decoder for. Windows editions without Media
//! Foundation (the N editions without their media pack) have none, and the file stays unreadable.

use windows::Win32::Media::MediaFoundation::{
    IMFSample, MFAudioFormat_Float, MFCreateMFByteStreamOnStream, MFCreateMediaType,
    MFCreateSourceReaderFromByteStream, MFMediaType_Audio, MFShutdown, MFStartup, MFSTARTUP_NOSOCKET,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::SHCreateMemStream;

/// The file's sample rate and its channels, or `None` when Windows can't decode it either.
pub fn decode(bytes: &[u8]) -> Option<(u32, Vec<Vec<f32>>)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).ok()?;
        let decoded = read(bytes);
        let _ = MFShutdown();
        decoded
    }
}

unsafe fn read(bytes: &[u8]) -> Option<(u32, Vec<Vec<f32>>)> {
    unsafe {
        let stream = SHCreateMemStream(Some(bytes))?;
        let reader = MFCreateSourceReaderFromByteStream(&MFCreateMFByteStreamOnStream(&stream).ok()?, None).ok()?;
        let first = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        // Float samples, at the file's own rate and channel count.
        let wanted = MFCreateMediaType().ok()?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).ok()?;
        wanted.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).ok()?;
        reader.SetCurrentMediaType(first, None, &wanted).ok()?;
        let format = reader.GetCurrentMediaType(first).ok()?;
        let channels = format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).ok()? as usize;
        let rate = format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).ok()?;
        if channels == 0 || rate == 0 {
            return None;
        }
        let mut planes = vec![Vec::new(); channels];
        loop {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            reader
                .ReadSample(first, 0, None, Some(&mut flags), None, Some(&mut sample))
                .ok()?;
            if let Some(sample) = sample {
                let buffer = sample.ConvertToContiguousBuffer().ok()?;
                let mut data = std::ptr::null_mut();
                let mut length = 0u32;
                buffer.Lock(&mut data, None, Some(&mut length)).ok()?;
                let samples = std::slice::from_raw_parts(data as *const f32, length as usize / 4);
                for frame in samples.chunks_exact(channels) {
                    for (plane, value) in planes.iter_mut().zip(frame) {
                        plane.push(*value);
                    }
                }
                let _ = buffer.Unlock();
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
        }
        Some((rate, planes))
    }
}
