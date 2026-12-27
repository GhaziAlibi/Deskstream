//! Decoding on Windows, with the decoders of Media Foundation. H.264 comes with Windows; HEVC and AV1
//! need Microsoft's extensions from its store, which most computers have.
#![allow(non_upper_case_globals)] // constant names come from the Windows SDK

use anyhow::{Context, Result, bail};
use std::{
    mem::ManuallyDrop,
    sync::{Arc, Mutex, Once},
};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*, Dxgi::Common::DXGI_FORMAT_NV12},
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree},
    },
    core::{GUID, Interface},
};
use wire::packet::Codec;

fn start() {
    static START: Once = Once::new();
    // SAFETY: plain calls. Each thread that uses COM has to say so.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        START.call_once(|| {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
        });
    }
}

fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

/// The decoders for this, best first.
fn decoders(codec: Codec) -> Result<Vec<IMFActivate>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(codec) };
    let (mut list, mut n) = (std::ptr::null_mut(), 0);
    // SAFETY: the list has `n` entries, which are ours after this, and is freed once.
    unsafe {
        // These use the graphics card as well, through Direct3D.
        MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), None, &mut list, &mut n)?;
        let found = (0..n as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
        CoTaskMemFree(Some(list as _));
        Ok(found)
    }
}

fn graphics() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    // SAFETY: plain calls with valid pointers.
    unsafe {
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
        let device: ID3D11Device = device.context("no device")?;
        // The decoder uses it from threads of its own.
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        Ok((device, context.context("no context")?))
    }
}

/// The names of what this computer decodes, and apart from them those that came later, as
/// `ToHost::Hello` wants them.
pub fn playable() -> (Vec<Codec>, Vec<String>) {
    let can = |c: &Codec| Decoder::open(*c, true).or_else(|_| Decoder::open(*c, false)).is_ok();
    let old = [Codec::Hevc, Codec::H264].into_iter().filter(can).collect();
    // Only where the graphics card does it, as others are faster otherwise.
    // SAFETY: a plain call.
    let card = || unsafe { anyhow::Ok(graphics()?.0.cast::<ID3D11VideoDevice>()?.CheckVideoDecoderFormat(&D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0, DXGI_FORMAT_NV12)?.as_bool()) };
    let av1 = card().unwrap_or(false) && can(&Codec::Av1);
    (old, av1.then(|| "av1".to_string()).into_iter().collect())
}

type Pool = Arc<Mutex<Vec<Vec<u8>>>>;

/// A picture in memory. Its memory is used again when it is dropped.
pub struct Picture {
    /// With what the encoder added to round the size up.
    pub w: i32,
    pub h: i32,
    /// Always NV12.
    pub planes: Vec<(*const u8, i32)>,
    memory: Vec<u8>,
    pool: Pool,
}

// SAFETY: the pointers are into `memory`, which belongs to the picture.
unsafe impl Send for Picture {}

impl Drop for Picture {
    fn drop(&mut self) {
        let mut p = self.pool.lock().unwrap();
        if p.len() < 4 {
            p.push(std::mem::take(&mut self.memory));
        }
    }
}

struct Card {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    _manager: IMFDXGIDeviceManager,
    /// Where pictures go to be read, with their size.
    copy: Option<(ID3D11Texture2D, u32, u32)>,
}

pub struct Decoder {
    mft: IMFTransform,
    card: Option<Card>,
    pool: Pool,
    frames: i64,
    pub codec: Codec,
}

impl Decoder {
    /// On the graphics card if `hardware` and that is possible, else on the processor.
    pub fn open(codec: Codec, hardware: bool) -> Result<Self> {
        start();
        // To compare the two, and for drivers that decode wrongly.
        let hardware = hardware && std::env::var_os("DESKSTREAM_SOFTWARE").is_none();
        let mut why = anyhow::anyhow!("Windows has no decoder for {codec:?}; its store has one");
        for a in decoders(codec)? {
            match Self::with(&a, codec, hardware) {
                Ok(d) => return Ok(d),
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    fn with(a: &IMFActivate, codec: Codec, hardware: bool) -> Result<Self> {
        // SAFETY: plain calls, with errors checked.
        unsafe {
            let mft: IMFTransform = a.ActivateObject()?;
            let attrs = mft.GetAttributes().ok();
            if let Some(a) = &attrs {
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            if let Ok(api) = mft.cast::<ICodecAPI>() {
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &true.into());
            }
            let aware = attrs.is_some_and(|a| a.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0);
            let card = if hardware && aware { Self::card(&mft).ok() } else { None };
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))?;
            // Only a start: the video itself says how large it is.
            t.SetUINT64(&MF_MT_FRAME_SIZE, 1920 << 32 | 1080)?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &t, 0).context("the decoder does not take this video")?;
            let d = Self { mft, card, pool: Pool::default(), frames: 0, codec };
            d.choose()?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    fn card(mft: &IMFTransform) -> Result<Card> {
        let (device, context) = graphics()?;
        let (mut token, mut manager) = (0, None);
        // SAFETY: the manager outlives its use, as the decoder holds it too.
        unsafe {
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("no device manager")?;
            manager.ResetDevice(&device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            Ok(Card { device, context, _manager: manager, copy: None })
        }
    }

    /// Picks NV12 from what the decoder offers.
    fn choose(&self) -> Result<()> {
        for i in 0.. {
            // SAFETY: plain calls. It fails at the end of the list.
            unsafe {
                let t = self.mft.GetOutputAvailableType(0, i).context("the decoder does not offer NV12")?;
                if t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    return Ok(self.mft.SetOutputType(0, &t, 0)?);
                }
            }
        }
        unreachable!()
    }

    /// What decodes.
    pub fn name(&self) -> String {
        if self.card.is_some() { "d3d11" } else { "software" }.into()
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Picture>> {
        // SAFETY: the buffer is as large as what is copied into it.
        unsafe {
            let b = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            b.Unlock()?;
            b.SetCurrentLength(data.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            // In units of 100 ns. Only their order matters.
            s.SetSampleTime(self.frames * 83333)?;
            s.SetSampleDuration(83333)?;
            self.frames += 1;
            self.mft.ProcessInput(0, &s, 0).context("the decoder failed")?;
        }
        // The last one counts, if there is more than one.
        let mut last = None;
        while let Some(s) = self.collect()? {
            last = Some(s);
        }
        last.map(|s| self.read(&s)).transpose()
    }

    fn collect(&self) -> Result<Option<IMFSample>> {
        // The size can change once or twice before a picture comes.
        for _ in 0..4 {
            // SAFETY: what the call leaves in `b` is taken out exactly once.
            unsafe {
                let mut b = [MFT_OUTPUT_DATA_BUFFER::default()];
                let info = self.mft.GetOutputStreamInfo(0)?;
                let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
                if !provides {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1 << 16))?)?;
                    b[0].pSample = ManuallyDrop::new(Some(s));
                }
                let mut status = 0;
                let r = self.mft.ProcessOutput(0, &mut b, &mut status);
                let sample = ManuallyDrop::take(&mut b[0].pSample);
                ManuallyDrop::drop(&mut b[0].pEvents);
                match r {
                    Ok(()) => return Ok(sample),
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose()?,
                    Err(e) => return Err(e).context("the decoder failed"),
                }
            }
        }
        bail!("the decoder keeps changing its mind")
    }

    fn read(&mut self, s: &IMFSample) -> Result<Picture> {
        let mut memory = self.pool.lock().unwrap().pop().unwrap_or_default();
        memory.clear();
        // SAFETY: a mapped or locked picture has as many rows as its size says, one and a half times
        // for NV12, each as long as its pitch.
        let (w, h, pitch) = unsafe {
            let first = s.GetBufferByIndex(0)?;
            match (&mut self.card, first.cast::<IMFDXGIBuffer>()) {
                (Some(card), Ok(d)) => {
                    let mut tex: Option<ID3D11Texture2D> = None;
                    d.GetResource(&ID3D11Texture2D::IID, &raw mut tex as *mut _)?;
                    let tex = tex.context("no picture")?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    tex.GetDesc(&mut desc);
                    let (w, h) = (desc.Width, desc.Height);
                    if card.copy.as_ref().is_none_or(|c| (c.1, c.2) != (w, h)) {
                        let desc = D3D11_TEXTURE2D_DESC { ArraySize: 1, MipLevels: 1, Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..desc };
                        let mut t = None;
                        card.device.CreateTexture2D(&desc, None, Some(&mut t))?;
                        card.copy = Some((t.context("no texture")?, w, h));
                    }
                    let copy = &card.copy.as_ref().unwrap().0;
                    card.context.CopySubresourceRegion(copy, 0, 0, 0, 0, &tex, d.GetSubresourceIndex()?, None);
                    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                    card.context.Map(copy, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
                    memory.extend_from_slice(std::slice::from_raw_parts(m.pData as *const u8, m.RowPitch as usize * h as usize * 3 / 2));
                    card.context.Unmap(copy, 0);
                    (w, h, m.RowPitch)
                }
                _ => {
                    let t = self.mft.GetOutputCurrentType(0)?;
                    let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
                    let (w, h) = ((size >> 32) as u32, size as u32);
                    let pitch = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(w).max(w);
                    let b = s.ConvertToContiguousBuffer()?;
                    let (mut p, mut len) = (std::ptr::null_mut(), 0);
                    b.Lock(&mut p, None, Some(&mut len))?;
                    memory.extend_from_slice(std::slice::from_raw_parts(p, len as usize));
                    b.Unlock()?;
                    (w, h, pitch)
                }
            }
        };
        let light = pitch as usize * h as usize;
        if memory.len() < light * 3 / 2 || w == 0 {
            bail!("the decoder returned half a picture");
        }
        let planes = vec![(memory.as_ptr(), pitch as i32), (memory[light..].as_ptr(), pitch as i32)];
        Ok(Picture { w: w as i32, h: h as i32, planes, memory, pool: self.pool.clone() })
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: a plain call.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}
