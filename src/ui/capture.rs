use std::time::{Duration, Instant};

use tracing::{debug, info, warn};
use windows::core::Interface;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_WRITE, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_WRITE_DISCARD, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, MonitorFromWindow,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HMONITOR,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};

// Mirrors capture.py: after DXGI loses the desktop (0x887A0026 ACCESS_LOST: alt-tab,
// fullscreen/mode switch, UAC, Ctrl+Alt+Del), reopen with exponential backoff.
const RETRY_BASE: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Unknown,
    Dxgi,
    Gdi,
}

/// Captures the desktop region directly behind the popup into a D3D11 shader resource.
///
/// Ported from `capture.py`:
/// - Uses **DXGI Desktop Duplication** (`IDXGIOutput1::DuplicateOutput`) first with
///   zero CPU readback (`CopySubresourceRegion` GPU-to-GPU crop).
/// - Latches `dxgi_worked`: once DXGI has succeeded once, outages (alt-tab, mode switch,
///   UAC, `DXGI_ERROR_ACCESS_LOST`) are recovered via exponential backoff (`0.25s → 4.0s`)
///   while holding the last valid frame — **never** falling back to GDI.
/// - Reopens automatically when the popup moves to a different monitor.
/// - Falls back to GDI `BitBlt` only if DXGI never worked on this machine.
pub struct RegionCapture {
    source: Source,
    dxgi_worked: bool,
    lost: bool,
    retry_at: Instant,
    retry_delay: Duration,

    dupl: Option<IDXGIOutputDuplication>,
    dupl_mon: Option<isize>,
    dupl_origin: (i32, i32),
    dupl_size: (i32, i32),

    width: u32,
    height: u32,
    gpu_tex: Option<ID3D11Texture2D>,
    gdi_tex: Option<ID3D11Texture2D>,
    srv: Option<ID3D11ShaderResourceView>,
    has_frame: bool,
}

impl RegionCapture {
    pub fn new() -> Self {
        Self {
            source: Source::Unknown,
            dxgi_worked: false,
            lost: false,
            retry_at: Instant::now(),
            retry_delay: RETRY_BASE,
            dupl: None,
            dupl_mon: None,
            dupl_origin: (0, 0),
            dupl_size: (0, 0),
            width: 0,
            height: 0,
            gpu_tex: None,
            gdi_tex: None,
            srv: None,
            has_frame: false,
        }
    }

    pub fn srv(&self) -> Option<&ID3D11ShaderResourceView> {
        if self.has_frame {
            self.srv.as_ref()
        } else {
            None
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn ensure_gpu_texture(&mut self, device: &ID3D11Device, w: u32, h: u32) -> Option<ID3D11Texture2D> {
        if self.width == w && self.height == h {
            if let Some(tex) = &self.gpu_tex {
                return Some(tex.clone());
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w.max(1),
            Height: h.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            if device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
                return None;
            }
            let tex = tex?;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            if device.CreateShaderResourceView(&tex, None, Some(&mut srv)).is_err() {
                return None;
            }
            self.width = w;
            self.height = h;
            self.gpu_tex = Some(tex.clone());
            self.gdi_tex = None;
            self.srv = srv;
            self.has_frame = false;
            Some(tex)
        }
    }

    fn ensure_gdi_texture(&mut self, device: &ID3D11Device, w: u32, h: u32) -> Option<ID3D11Texture2D> {
        if self.width == w && self.height == h {
            if let Some(tex) = &self.gdi_tex {
                return Some(tex.clone());
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w.max(1),
            Height: h.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
        };
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            if device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
                return None;
            }
            let tex = tex?;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            if device.CreateShaderResourceView(&tex, None, Some(&mut srv)).is_err() {
                return None;
            }
            self.width = w;
            self.height = h;
            self.gdi_tex = Some(tex.clone());
            self.gpu_tex = None;
            self.srv = srv;
            self.has_frame = false;
            Some(tex)
        }
    }

    fn drop_dupl(&mut self) {
        self.dupl = None;
        self.dupl_mon = None;
    }

    fn mark_lost(&mut self, why: &str) {
        if !self.lost {
            warn!("screen capture lost ({why}); holding last frame and reopening");
        } else {
            self.retry_delay = (self.retry_delay * 2).min(RETRY_MAX);
        }
        self.lost = true;
        self.retry_at = Instant::now() + self.retry_delay;
        self.drop_dupl();
    }

    fn open_dupl(&mut self, device: &ID3D11Device, target_mon: HMONITOR) -> Result<(), String> {
        self.drop_dupl();
        unsafe {
            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|e| format!("cast IDXGIDevice failed: {e}"))?;
            let adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| format!("GetAdapter failed: {e}"))?;

            let mut found_out: Option<(IDXGIOutput1, RECT)> = None;
            let mut first_out: Option<(IDXGIOutput1, RECT)> = None;

            let mut i = 0u32;
            while let Ok(out) = adapter.EnumOutputs(i) {
                i += 1;
                if let Ok(desc) = out.GetDesc() {
                    if let Ok(out1) = out.cast::<IDXGIOutput1>() {
                        if first_out.is_none() {
                            first_out = Some((out1.clone(), desc.DesktopCoordinates));
                        }
                        if desc.Monitor == target_mon {
                            found_out = Some((out1, desc.DesktopCoordinates));
                            break;
                        }
                    }
                }
            }

            let (out1, coords) = found_out
                .or(first_out)
                .ok_or_else(|| "no DXGI output found".to_string())?;

            let dupl = out1
                .DuplicateOutput(device)
                .map_err(|e| format!("DuplicateOutput failed: {e}"))?;

            self.dupl = Some(dupl);
            self.dupl_mon = Some(target_mon.0 as isize);
            self.dupl_origin = (coords.left, coords.top);
            self.dupl_size = (coords.right - coords.left, coords.bottom - coords.top);
            Ok(())
        }
    }

    /// Capture screen rect `(x, y, w, h)` for `hwnd`.
    /// Returns `true` if a valid texture is available (either freshly captured or held during outage).
    pub fn capture_region(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        hwnd: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }

        if matches!(self.source, Source::Unknown | Source::Dxgi) {
            if self.lost && Instant::now() < self.retry_at {
                // Still backing off; keep holding the last good frame.
                return self.has_frame;
            }
            match self.grab_dxgi(device, ctx, hwnd, x, y, w, h) {
                Ok(_fresh) => {
                    self.source = Source::Dxgi;
                    self.dxgi_worked = true;
                    if self.lost {
                        info!("screen capture back");
                        self.lost = false;
                        self.retry_delay = RETRY_BASE;
                    }
                    return self.has_frame;
                }
                Err(err) => {
                    if !self.dxgi_worked {
                        // DXGI never worked on this machine: fall back to GDI.
                        warn!("DXGI Desktop Duplication unavailable ({err}); using GDI fallback");
                        self.drop_dupl();
                        self.source = Source::Gdi;
                    } else {
                        // Outage after DXGI previously worked: never fall back to GDI.
                        self.mark_lost(&err);
                        return self.has_frame;
                    }
                }
            }
        }

        if self.source == Source::Gdi {
            return self.grab_gdi(device, ctx, x, y, w, h);
        }
        self.has_frame
    }

    fn grab_dxgi(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        hwnd: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> Result<bool, String> {
        let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mon_key = mon.0 as isize;
        if self.dupl.is_none() || self.dupl_mon != Some(mon_key) {
            self.open_dupl(device, mon)?;
        }

        let dst_tex = self
            .ensure_gpu_texture(device, w as u32, h as u32)
            .ok_or_else(|| "failed creating destination texture".to_string())?;

        let dupl = self.dupl.as_ref().unwrap().clone();
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;

        let hr = unsafe { dupl.AcquireNextFrame(0, &mut frame_info, &mut resource) };
        if let Err(e) = hr {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                // Desktop hasn't been redrawn since last frame — keep existing texture!
                return Ok(false);
            }
            if e.code() == DXGI_ERROR_ACCESS_LOST {
                return Err("DXGI_ERROR_ACCESS_LOST".into());
            }
            return Err(format!("AcquireNextFrame failed: {e}"));
        }

        let copy_res = (|| -> Result<bool, String> {
            let res = resource.ok_or_else(|| "AcquireNextFrame returned null resource".to_string())?;
            let src_tex: ID3D11Texture2D = res
                .cast()
                .map_err(|e| format!("cast ID3D11Texture2D failed: {e}"))?;

            let (ox, oy) = self.dupl_origin;
            let (mw, mh) = self.dupl_size;

            let src_l = (x - ox).clamp(0, mw);
            let src_t = (y - oy).clamp(0, mh);
            let src_r = (x + w - ox).clamp(0, mw);
            let src_b = (y + h - oy).clamp(0, mh);

            if src_r <= src_l || src_b <= src_t {
                return Ok(false);
            }

            let dst_x = (src_l - (x - ox)).max(0) as u32;
            let dst_y = (src_t - (y - oy)).max(0) as u32;

            let src_box = D3D11_BOX {
                left: src_l as u32,
                top: src_t as u32,
                front: 0,
                right: src_r as u32,
                bottom: src_b as u32,
                back: 1,
            };

            unsafe {
                ctx.CopySubresourceRegion(&dst_tex, 0, dst_x, dst_y, 0, &src_tex, 0, Some(&src_box));
            }
            self.has_frame = true;
            Ok(true)
        })();

        unsafe {
            let _ = dupl.ReleaseFrame();
        }
        copy_res
    }

    fn grab_gdi(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> bool {
        let tex = match self.ensure_gdi_texture(device, w as u32, h as u32) {
            Some(t) => t,
            None => return false,
        };

        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return self.has_frame;
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                ReleaseDC(None, screen_dc);
                return self.has_frame;
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(h) => h,
                Err(_) => {
                    let _ = DeleteDC(mem_dc);
                    ReleaseDC(None, screen_dc);
                    return self.has_frame;
                }
            };

            let old_obj = SelectObject(mem_dc, hbm);
            let blt_ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, x, y, SRCCOPY).is_ok();

            if blt_ok && !bits.is_null() {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if ctx
                    .Map(&tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                    .is_ok()
                {
                    let src_stride = (w as usize) * 4;
                    let dst_stride = mapped.RowPitch as usize;
                    let src_ptr = bits as *const u8;
                    let dst_ptr = mapped.pData as *mut u8;
                    for row in 0..(h as usize) {
                        std::ptr::copy_nonoverlapping(
                            src_ptr.add(row * src_stride),
                            dst_ptr.add(row * dst_stride),
                            src_stride,
                        );
                    }
                    ctx.Unmap(&tex, 0);
                    self.has_frame = true;
                } else {
                    debug!("D3D11 Map failed during GDI fallback upload");
                }
            }

            SelectObject(mem_dc, old_obj);
            let _ = DeleteObject(hbm);
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            self.has_frame
        }
    }
}
