//! 画像（箱絵・アイコン）を読み込んで、描ける画素（乗算済みアルファの BGRA）にする。
//! 読み込みは Windows 標準の WIC。裏のスレッドで使う（COM は呼ぶ側で初期化しておく）。

use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic,
    WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};

/// 描ける画素。id は描画先がビットマップを覚えておくための番号（画像ごとに違う）。
pub struct Image {
    pub id: u64,
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// 画像のバイト列を w×h に縮めて読む（縦横比は呼ぶ側で合わせる）。
pub fn decode(bytes: &[u8], w: u32, h: u32) -> Option<Image> {
    // SAFETY: COM は呼ぶ側のスレッドで初期化してある。受け取り先は手元の変数
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .ok()?;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&converter, w, h, WICBitmapInterpolationModeHighQualityCubic)
            .ok()?;
        let mut px = vec![0u8; (w * h * 4) as usize];
        scaler.CopyPixels(std::ptr::null(), w * 4, &mut px).ok()?;
        Some(Image {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            w,
            h,
            px,
        })
    }
}
