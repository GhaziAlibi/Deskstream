//! Hardware video encoding through Media Foundation, which every GPU vendor's driver plugs into.
#![allow(non_upper_case_globals)] // constant names come from the Windows SDK

use crate::{EncoderConfig, av1, patience::Silence};
use anyhow::{Context, Result, bail};
use std::{
    mem::ManuallyDrop,
    sync::Once,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
        Media::MediaFoundation::*,
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree},
            Variant::VARIANT,
        },
    },
    core::{GUID, Interface},
};
use wire::packet::Codec;

pub(crate) struct Encoder {
    pub name: String,
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    api: ICodecAPI,
    _manager: IMFDXGIDeviceManager,
    pub codec: Codec,
    fps: u32,
    frames: i64,
    /// Those that came out again.
    done: i64,
    /// Inputs the encoder has asked for and not received yet.
    wanted: u32,
    /// Outputs it has announced and we have not collected yet.
    waiting: u32,
    headers: Vec<u8>,
    /// A keyframe was requested and goes with the next input.
    key_due: bool,
    silence: Silence,
}

fn pair(hi: u32, lo: u32) -> u64 {
    (hi as u64) << 32 | lo as u64
}

fn set(api: &ICodecAPI, what: &GUID, v: VARIANT) -> bool {
    unsafe { api.SetValue(what, &v) }.is_ok()
}

impl Encoder {
    pub fn open(device: &ID3D11Device, cfg: EncoderConfig) -> Result<Self> {
        static START: Once = Once::new();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            START.call_once(|| {
                let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
            });
            let subtype = match cfg.codec {
                Codec::H264 => MFVideoFormat_H264,
                Codec::Hevc => MFVideoFormat_HEVC,
                Codec::Av1 => MFVideoFormat_AV1,
            };
            let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
            let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
            let (mut list, mut n) = (std::ptr::null_mut(), 0);
            MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), Some(&output), &mut list, &mut n)?;
            let found: Vec<IMFActivate> = (0..n as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
            CoTaskMemFree(Some(list as _));
            if found.is_empty() {
                bail!("no hardware {:?} encoder; check the graphics driver", cfg.codec);
            }
            let mut log = vec![];
            // With two GPUs, only the one that owns the picture accepts our device.
            for a in found {
                let name = name_of(&a);
                match Self::start(&a, device, cfg, subtype, &name) {
                    Ok(e) => return Ok(e),
                    Err(e) => {
                        let _ = a.ShutdownObject();
                        log.push(format!("{name}: {e:#}"));
                    }
                }
            }
            bail!("no {:?} encoder works:\n  {}", cfg.codec, log.join("\n  "))
        }
    }

    unsafe fn start(a: &IMFActivate, device: &ID3D11Device, cfg: EncoderConfig, subtype: GUID, name: &str) -> Result<Self> {
        unsafe {
            let mft: IMFTransform = a.ActivateObject()?;
            let attrs = mft.GetAttributes()?;
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
                bail!("not an asynchronous encoder");
            }
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);

            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("no device manager")?;
            manager.ResetDevice(device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize).context("other graphics card")?;

            // Rate control has to be chosen before the types; drivers ignore what they lack.
            let api: ICodecAPI = mft.cast()?;
            set(&api, &CODECAPI_AVLowLatencyMode, true.into());
            set(&api, &CODECAPI_AVEncCommonRateControlMode, (eAVEncCommonRateControlMode_CBR.0 as u32).into());
            set(&api, &CODECAPI_AVEncCommonMeanBitRate, cfg.bitrate.into());
            set(&api, &CODECAPI_AVEncCommonBufferSize, (cfg.bitrate / cfg.fps * 2).into());
            set(&api, &CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into());
            // Keyframes only on request. Some drivers cap this; an extra keyframe does no harm.
            if !set(&api, &CODECAPI_AVEncMPVGOPSize, (1u32 << 20).into()) {
                set(&api, &CODECAPI_AVEncMPVGOPSize, (cfg.fps * 60).into());
            }

            let video = |sub: &GUID| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pair(cfg.width, cfg.height))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pair(cfg.fps, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                Ok(t)
            };
            let out = video(&subtype)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate)?;
            let profile = match cfg.codec {
                Codec::H264 => eAVEncH264VProfile_High.0,
                Codec::Hevc => eAVEncH265VProfile_Main_420_8.0,
                Codec::Av1 => eAVEncAV1VProfile_Main_420_8.0,
            };
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32)?;
            mft.SetOutputType(0, &out, 0).context("size, rate or profile not supported")?;
            mft.SetInputType(0, &video(&MFVideoFormat_NV12)?, 0).context("input format not supported")?;

            mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                name: name.into(),
                events: mft.cast()?,
                mft,
                api,
                _manager: manager,
                codec: cfg.codec,
                fps: cfg.fps,
                frames: 0,
                done: 0,
                wanted: 0,
                waiting: 0,
                headers: vec![],
                key_due: false,
                silence: Silence::default(),
            })
        }
    }

    /// Takes in what the encoder has announced, waiting for `ok` up to `limit`.
    fn pump(&mut self, limit: Duration, ok: impl Fn(&Self) -> bool) -> Result<bool> {
        let until = Instant::now() + limit;
        loop {
            // Drain first: announcements queue up.
            loop {
                match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(e) => match MF_EVENT_TYPE(unsafe { e.GetType()? } as i32) {
                        METransformNeedInput => self.wanted += 1,
                        METransformHaveOutput => self.waiting += 1,
                        MEError => bail!("the encoder reported an error: {:?}", unsafe { e.GetStatus() }),
                        _ => {}
                    },
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                    Err(e) => return Err(e.into()),
                }
            }
            if ok(self) {
                return Ok(true);
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// Waits a moment until it wants a picture or has a frame. False when it does not yet, as the
    /// graphics card is busy. An error when that lasts.
    pub fn listen(&mut self) -> Result<bool> {
        let heard = self.pump(Duration::from_millis(100), |e| e.wanted > 0 || e.waiting > 0)?;
        if self.silence.hangs(heard, Instant::now()) {
            bail!("the encoder stopped responding");
        }
        Ok(heard)
    }

    /// Call it once `listen` has returned true.
    pub fn encode(&mut self, tex: &ID3D11Texture2D, key: bool, out: &mut Vec<u8>) -> Result<Option<bool>> {
        self.key_due |= key;
        if self.wanted > 0 {
            unsafe {
                if std::mem::take(&mut self.key_due) {
                    set(&self.api, &CODECAPI_AVEncVideoForceKeyFrame, 1u32.into());
                }
                let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
                buf.SetCurrentLength(buf.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&buf)?;
                let step = 10_000_000 / self.fps as i64;
                s.SetSampleTime(self.frames * step)?;
                s.SetSampleDuration(step)?;
                self.mft.ProcessInput(0, &s, 0)?;
            }
            self.frames += 1;
            self.wanted -= 1;
        }
        // Normally done within a few milliseconds. If not, the frame comes out with the next call.
        if !self.pump(Duration::from_secs(1) / self.fps * 2, |e| e.waiting > 0)? {
            return Ok(None);
        }
        self.waiting -= 1;
        self.collect(out)
    }

    pub fn behind(&self) -> i64 {
        self.frames - self.done
    }

    fn collect(&mut self, out: &mut Vec<u8>) -> Result<Option<bool>> {
        unsafe {
            let mut b = [MFT_OUTPUT_DATA_BUFFER::default()];
            let info = self.mft.GetOutputStreamInfo(0)?;
            let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            if !provides {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1 << 20))?)?;
                b[0].pSample = ManuallyDrop::new(Some(s));
            }
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut b, &mut status);
            let sample = ManuallyDrop::take(&mut b[0].pSample);
            ManuallyDrop::drop(&mut b[0].pEvents);
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            }
            let sample = sample.context("the encoder returned nothing")?;
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let buf = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            buf.Lock(&mut p, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(p, len as usize);
            if key && !has_parameter_sets(self.codec, data) {
                // A viewer that joins now needs these, and some drivers send them only once.
                if self.headers.is_empty() {
                    self.headers = self.sequence_header().unwrap_or_default();
                }
                out.extend_from_slice(&self.headers);
            }
            out.extend_from_slice(data);
            buf.Unlock()?;
            self.done += 1;
            Ok(Some(key))
        }
    }

    unsafe fn sequence_header(&self) -> Result<Vec<u8>> {
        unsafe {
            let t = self.mft.GetOutputCurrentType(0)?;
            let mut v = vec![0; t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)? as usize];
            t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut v, None)?;
            Ok(if self.codec == Codec::Av1 { av1::sequence_header(&v).to_vec() } else { v })
        }
    }

    pub fn set_bitrate(&mut self, bps: u32) -> bool {
        set(&self.api, &CODECAPI_AVEncCommonBufferSize, (bps / self.fps * 2).into());
        set(&self.api, &CODECAPI_AVEncCommonMeanBitRate, bps.into())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            // Asynchronous transforms hold threads until told to stop.
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}

unsafe fn name_of(a: &IMFActivate) -> String {
    let (mut p, mut n) = (windows::core::PWSTR::null(), 0);
    unsafe {
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut n).is_err() {
            return "encoder".into();
        }
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

/// Whether a frame carries what a decoder needs to start: an SPS, or the sequence header of AV1.
fn has_parameter_sets(codec: Codec, d: &[u8]) -> bool {
    if codec == Codec::Av1 {
        return av1::has_sequence_header(d);
    }
    d.windows(4).take(512).any(|w| {
        w[..3] == [0, 0, 1]
            && match codec {
                Codec::H264 => w[3] & 0x1f == 7,
                Codec::Hevc => w[3] >> 1 & 0x3f == 33,
                Codec::Av1 => false,
            }
    })
}
