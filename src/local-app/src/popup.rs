//! 仅摘要线程访问数据库，窗口及其图形资源归托盘线程所有。
use crate::{
    assets::png,
    desktop::{self, wide},
};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value as V;
use std::{cell::RefCell, path::Path, ptr::null_mut, sync::Mutex, time::Instant};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Gdi::*, GdiPlus as gp},
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetLocalTime},
    UI::{Shell::SHCreateMemStream, WindowsAndMessaging::*},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    position: String,
    scale: u16,
    seconds: u16,
    opacity: u8,
    pub(crate) partial: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            position: "br".into(),
            scale: 100,
            seconds: 10,
            opacity: 98,
            partial: false,
        }
    }
}
struct Card {
    hash: String,
    b: V,
    options: Options,
    preview: bool,
    record: String,
    run: usize,
    full: bool,
}
static PENDING: Mutex<Option<Card>> = Mutex::new(None);

fn record(results: impl Iterator<Item = String>) -> (String, usize) {
    let (mut wins, mut losses, mut draws, mut streak) = (0, 0, 0, 0);
    for (n, v) in results.enumerate() {
        match v.as_str() {
            "胜利" => {
                wins += 1;
                if n == streak {
                    streak += 1
                }
            }
            "失败" => losses += 1,
            "平局" => draws += 1,
            _ => {}
        }
    }
    let total = wins + losses + draws;
    let draw = if draws > 0 {
        format!("   {draws} 平")
    } else {
        String::new()
    };
    let text = if total == 0 {
        "暂无有效结算".into()
    } else {
        format!(
            "{wins} 胜   {losses} 负{draw}    {:.1}%",
            100. * wins as f64 / total as f64
        )
    };
    (text, streak)
}
pub fn send(
    root: &Path,
    c: &Connection,
    hash: &str,
    options: &Options,
    preview: bool,
) -> Result<()> {
    if !preview && c.query_row(
        "SELECT EXISTS(SELECT 1 FROM settled_revisions WHERE previous=?)",
        [hash],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let raw:String=c.query_row("SELECT coalesce(detail,brief) FROM summaries WHERE hash=? AND hash NOT IN (SELECT hash FROM trash)",[hash],|r|r.get(0))?;
    let mut b: V = serde_json::from_str(&raw)?;
    let full =
        b["state"] == "战报可用" && matches!(b["result"].as_str(), Some("胜利" | "失败" | "平局"));
    if !(full || b["state"] == "无结算" && (preview || options.partial)) {
        ensure!(!preview, "该对局暂无可用摘要");
        return Ok(());
    }
    replay_lite::display_names(&mut b);
    let date = b["stamp"].as_str().unwrap_or("").get(..10).unwrap_or("");
    let mut stmt=c.prepare("SELECT coalesce(CASE WHEN json_extract(brief,'$.state')='战报可用' THEN json_extract(brief,'$.result') END,'') FROM summaries
 WHERE hash NOT IN (SELECT previous FROM settled_revisions) AND hash NOT IN (SELECT hash FROM trash) AND json_extract(brief,'$.owner')=?1 AND substr(json_extract(brief,'$.stamp'),1,10)=?2 ORDER BY json_extract(brief,'$.stamp') DESC,hash DESC")?;
    let rows = stmt
        .query_map([b["owner"].as_str().unwrap_or(""), date], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (record, run) = record(rows.into_iter());
    *PENDING.lock().unwrap() = Some(Card {
        hash: hash.into(),
        b,
        options: options.clone(),
        preview,
        record,
        run,
        full,
    });
    ensure!(desktop::post_battle(root), "无法联系托盘，请重启应用");
    Ok(())
}
const W: i32 = 386;
const FG: u32 = 0xe5f2fa;
const MUTED: u32 = 0xb3cdd9;
const MINT: u32 = 0x5ee0cc;
const GOLD: u32 = 0xffce77;
const BG: u32 = 0x0c212c;
fn rgb(v: u32) -> u32 {
    v.swap_bytes() >> 8
}
struct Canvas {
    dc: HDC,
    k: f32,
}
impl Canvas {
    fn px(&self, v: i32) -> i32 {
        (v as f32 * self.k).round() as i32
    }
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }
    fn fill(&self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        unsafe {
            let brush = CreateSolidBrush(rgb(color));
            FillRect(self.dc, &self.rect(x, y, w, h), brush);
            DeleteObject(brush);
        }
    }
    fn text(&self, area: [i32; 4], s: &str, size: i32, color: u32, align: u32) {
        let [x, y, w, h] = area;
        unsafe {
            let font = CreateFontW(
                -self.px(size),
                0,
                0,
                0,
                if size >= 15 { 700 } else { 400 },
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Microsoft YaHei UI").as_ptr(),
            );
            let old = SelectObject(self.dc, font);
            SetBkMode(self.dc, TRANSPARENT as i32);
            SetTextColor(self.dc, rgb(color));
            DrawTextW(
                self.dc,
                wide(s).as_ptr(),
                -1,
                &mut self.rect(x, y, w, h),
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
            );
            SelectObject(self.dc, old);
            DeleteObject(font);
        }
    }
    fn image(&self, key: &str, x: i32, y: i32, w: i32, h: i32) {
        let Some(bytes) = png(key) else { return };
        unsafe {
            let stream = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
            if stream.is_null() {
                return;
            }
            let mut img = null_mut();
            if gp::GdipLoadImageFromStream(stream, &mut img) == 0 {
                let mut g = null_mut();
                if gp::GdipCreateFromHDC(self.dc, &mut g) == 0 {
                    gp::GdipDrawImageRectI(g, img, self.px(x), self.px(y), self.px(w), self.px(h));
                    gp::GdipDeleteGraphics(g);
                }
                gp::GdipDisposeImage(img);
            }
            // IStream 继承 IUnknown，其第三个方法是 Release。必须先释放图像再释放流。
            let table = *(stream as *const *const *const std::ffi::c_void);
            let release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
                std::mem::transmute(*table.add(2));
            release(stream);
        }
    }
    fn draw(&self, c: &Card, h: i32) {
        let b = &c.b;
        let field = |k: &str| b[k].as_str().unwrap_or("");
        let ship = &b["ship"];
        let accent = match field("result") {
            "胜利" => MINT,
            "失败" => 0xff827a,
            _ => GOLD,
        };
        self.fill(0, 0, W, h, 0x325464);
        self.fill(1, 1, W - 2, h - 2, BG);
        self.fill(1, 1, W - 2, 45, 0x102933);
        unsafe {
            DrawIconEx(
                self.dc,
                self.px(18),
                self.px(13),
                LoadIconW(
                    GetModuleHandleW(null_mut()),
                    std::ptr::without_provenance(1),
                ),
                self.px(21),
                self.px(21),
                0,
                null_mut(),
                DI_NORMAL,
            );
        }
        self.text([47, 0, 122, 46], env!("WBR_NAME"), 15, FG, 0);
        self.text(
            [165, 0, 110, 46],
            if c.preview {
                "战报预览"
            } else {
                "赛后战报"
            },
            13,
            MUTED,
            0,
        );
        self.text([288, 0, 54, 46], "设置", 13, MUTED, DT_CENTER);
        self.text([342, 0, 40, 46], "×", 20, MUTED, DT_CENTER);
        self.fill(1, 47, W - 2, 116, 0x10343e);
        let map = field("mapKey").rsplit('/').next().unwrap_or("");
        unsafe {
            let saved = SaveDC(self.dc);
            IntersectClipRect(
                self.dc,
                self.px(199),
                self.px(47),
                self.px(W - 1),
                self.px(163),
            );
            self.image(&format!("terrain/{map}.png"), 199, 11, 187, 187);
            RestoreDC(self.dc, saved);
        }
        self.text(
            [19, 53, 176, 47],
            if c.full { field("result") } else { "未结算" },
            30,
            accent,
            0,
        );
        self.image(
            &format!("flags/flag_{}.png", ship["nation"].as_str().unwrap_or("")),
            20,
            105,
            25,
            18,
        );
        self.image(
            &format!(
                "roster-type-icons/{}.png",
                ship["kind"].as_str().unwrap_or("")
            ),
            51,
            108,
            18,
            12,
        );
        let tier = ["", "Ⅰ", "Ⅱ", "Ⅲ", "Ⅳ", "Ⅴ", "Ⅵ", "Ⅶ", "Ⅷ", "Ⅸ", "Ⅹ", "★"]
            .get(ship["tier"].as_u64().unwrap_or(0) as usize)
            .unwrap_or(&"");
        self.text([74, 100, 24, 28], tier, 15, MUTED, DT_CENTER);
        self.text(
            [102, 100, 125, 28],
            ship["name"].as_str().unwrap_or("未知舰船"),
            16,
            FG,
            0,
        );
        self.text(
            [20, 128, 208, 25],
            &format!(
                "{}   {}   {}",
                field("map"),
                field("mode"),
                field("stamp").get(11..16).unwrap_or("")
            ),
            13,
            MUTED,
            0,
        );
        if c.full {
            for (i, (key, name)) in [("dmg", "伤害"), ("kills", "击沉"), ("xp", "基础经验")]
                .iter()
                .enumerate()
            {
                let x = [18, 161, 255][i];
                let width = [140, 92, 114][i];
                let value = b[*key].as_u64().map(number).unwrap_or_else(|| "—".into());
                self.text([x, 176, width, 34], &value, 23, FG, DT_CENTER);
                self.text([x, 208, width, 24], name, 13, MUTED, DT_CENTER);
                if i > 0 {
                    self.fill(x - 2, 180, 1, 47, 0x233d48)
                }
            }
            let ribbons = &b["fleet"][b["own"].as_u64().unwrap_or_default() as usize]["ribbons"];
            let items: Vec<_> = [
                "frag",
                "assist",
                "plane",
                "splane",
                "crit",
                "citadel",
                "base_capture",
                "base_capture_assist",
                "base_defense",
                "burn",
                "flood",
                "detected",
                "torpedo",
                "bomb",
                "rocket",
                "dbomb",
                "secondary_caliber",
                "main_caliber",
                "mine",
                "acoustic_hit",
                "acid",
                "building_kill",
                "dbomb_mine",
                "demining_mine",
                "demining_minefield",
                "demining",
                "drop",
                "missile",
                "phaser_laser",
                "shield",
                "suppressed",
                "wave",
            ]
            .iter()
            .filter_map(|k| {
                let n = ribbons[*k].as_u64()?;
                let key = format!("ribbon-icons/ribbon_{k}.png");
                (n > 0 && png(&key).is_some()).then_some((key, n))
            })
            .take(6)
            .collect();
            let stride = (356 / items.len().max(1) as i32).min(80);
            let start = (W - stride * items.len() as i32) / 2;
            for (i, (key, n)) in items.iter().enumerate() {
                let x = start + i as i32 * stride;
                self.image(key, x + 3, 248, stride - 7, 22);
                self.text(
                    [x + 1, 254, stride - 5, 18],
                    &format!("×{n}"),
                    13,
                    0x081018,
                    DT_RIGHT,
                );
                self.text(
                    [x, 253, stride - 5, 18],
                    &format!("×{n}"),
                    13,
                    0xffffff,
                    DT_RIGHT,
                );
            }
            if let Some(rank) = b["rank"].as_u64() {
                self.text(
                    [19, 275, 198, 39],
                    &format!("队内第 {rank} 名"),
                    14,
                    if rank == 1 { GOLD } else { FG },
                    0,
                )
            }
            if let Some(alive) = b["alive"].as_bool() {
                self.text(
                    [225, 275, 142, 39],
                    if alive { "存活" } else { "已沉没" },
                    14,
                    MUTED,
                    DT_RIGHT,
                )
            }
        } else {
            self.text(
                [18, 163, 350, 46],
                "回放中没有结算信息，本场不计入胜率。",
                14,
                MUTED,
                DT_CENTER,
            )
        }
        let y = h - 104;
        self.fill(1, y, W - 2, 1, 0x325464);
        let mut now = SYSTEMTIME::default();
        unsafe { GetLocalTime(&mut now) };
        let date = field("stamp").get(..10).unwrap_or("");
        let day = if date == format!("{:04}-{:02}-{:02}", now.wYear, now.wMonth, now.wDay) {
            "今日"
        } else {
            date.get(5..).unwrap_or("当日")
        };
        self.text(
            [18, y, 285, 44],
            &format!("{day}    {}", c.record),
            14,
            FG,
            0,
        );
        if c.run > 1 {
            self.text(
                [292, y, 76, 44],
                &format!("{} 连胜", c.run),
                14,
                GOLD,
                DT_RIGHT,
            )
        }
        for (x, col, txt) in [
            (18, 0x173440, "今日战绩"),
            (
                199,
                MINT,
                if c.full {
                    "查看战报  ↗"
                } else {
                    "查看对局  ↗"
                },
            ),
        ] {
            self.fill(x, y + 47, 169, 36, col);
            self.text(
                [x, y + 47, 169, 36],
                txt,
                15,
                if col == MINT { BG } else { FG },
                DT_CENTER,
            );
        }
    }
}
fn number(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{},{:03}", number(n / 1000), n % 1000)
    }
}

struct Active {
    hwnd: HWND,
    canvas: Canvas,
    bitmap: HBITMAP,
    card: Card,
    h: i32,
    last: Instant,
    left: f32,
}
impl Drop for Active {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.canvas.dc);
            DeleteObject(self.bitmap);
        }
    }
}
thread_local! {static ACTIVE:RefCell<Option<Active>>=const{RefCell::new(None)};}
pub fn show(owner: HWND) {
    let Some(card) = PENDING.lock().unwrap().take() else {
        return;
    };
    unsafe {
        let old = ACTIVE.with_borrow(|a| a.as_ref().map(|a| a.hwnd));
        if let Some(o) = old {
            DestroyWindow(o);
        }
        let class = wide("WbrBattleCard");
        let instance = GetModuleHandleW(null_mut());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            lpszClassName: class.as_ptr(),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            ..Default::default()
        });
        let k = card.options.scale.clamp(86, 114) as f32 / 100.;
        let h = if card.full { 422 } else { 313 };
        let width = (W as f32 * k).round() as i32;
        let height = (h as f32 * k).round() as i32;
        let mut area = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0);
        let pos = &card.options.position;
        let x = if pos.ends_with('l') {
            area.left + 16
        } else {
            area.right - width - 16
        };
        let y = if pos.starts_with('t') {
            area.top + 16
        } else {
            area.bottom - height - 16
        };
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class.as_ptr(),
            wide("赛后战报").as_ptr(),
            WS_POPUP,
            x,
            y,
            width,
            height,
            owner,
            null_mut(),
            instance,
            null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        let screen = GetDC(hwnd);
        let canvas = Canvas {
            dc: CreateCompatibleDC(screen),
            k,
        };
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        ReleaseDC(hwnd, screen);
        SelectObject(canvas.dc, bitmap);
        let mut token = 0;
        if gp::GdiplusStartup(
            &mut token,
            &gp::GdiplusStartupInput {
                GdiplusVersion: 1,
                ..Default::default()
            },
            null_mut(),
        ) != 0
        {
            DeleteDC(canvas.dc);
            DeleteObject(bitmap);
            DestroyWindow(hwnd);
            return;
        }
        canvas.draw(&card, h);
        gp::GdiplusShutdown(token);
        SetWindowRgn(
            hwnd,
            CreateRoundRectRgn(0, 0, width + 1, height + 1, 22, 22),
            1,
        );
        let left = card.options.seconds.clamp(5, 30) as f32;
        ACTIVE.set(Some(Active {
            hwnd,
            canvas,
            bitmap,
            card,
            h,
            last: Instant::now(),
            left,
        }));
        SetLayeredWindowAttributes(hwnd, 0, 1, LWA_ALPHA);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, 1, 40, None);
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
            WM_DESTROY => {
                ACTIVE.set(None);
            }
            WM_PAINT | WM_PRINTCLIENT | WM_PRINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = if msg == WM_PAINT {
                    BeginPaint(hwnd, &mut ps)
                } else {
                    w as HDC
                };
                ACTIVE.with_borrow(|a| {
                    if let Some(a) = a {
                        let g = Canvas { dc, k: a.canvas.k };
                        BitBlt(dc, 0, 0, g.px(W), g.px(a.h), a.canvas.dc, 0, 0, SRCCOPY);
                        g.fill(
                            0,
                            a.h - 4,
                            (W as f32 * a.left / a.card.options.seconds.clamp(5, 30) as f32) as i32,
                            3,
                            MINT,
                        );
                    }
                });
                if msg == WM_PAINT {
                    EndPaint(hwnd, &ps);
                }
            }
            WM_TIMER => {
                let mut pt = POINT::default();
                let mut r = RECT::default();
                GetCursorPos(&mut pt);
                GetWindowRect(hwnd, &mut r);
                let alpha = ACTIVE.with_borrow_mut(|a| {
                    let a = a.as_mut()?;
                    let dt = a.last.elapsed().as_secs_f32();
                    a.last = Instant::now();
                    if PtInRect(&r, pt) == 0 {
                        a.left -= dt
                    }
                    let elapsed = if PtInRect(&r, pt) != 0 {
                        1.0
                    } else {
                        a.card.options.seconds.clamp(5, 30) as f32 - a.left
                    };
                    let opacity = a.card.options.opacity.clamp(65, 100) as f32 * 2.55;
                    (a.left > 0.).then_some(
                        (opacity * (a.left * 5.).min(1.) * ((elapsed + 0.03) * 8.).min(1.)) as u8,
                    )
                });
                if let Some(alpha) = alpha {
                    SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                } else {
                    DestroyWindow(hwnd);
                }
            }
            WM_LBUTTONUP => {
                let action = ACTIVE.with_borrow(|a| {
                    let a = a.as_ref()?;
                    let x = (l & 65535) as f32 / a.canvas.k;
                    let y = (l >> 16) as f32 / a.canvas.k;
                    if y < 46. && x > 342. {
                        Some(String::new())
                    } else if y < 46. && x > 288. {
                        Some("#settings".into())
                    } else if y > a.h as f32 - 58. && x < 193. {
                        Some(format!("#today/{}", a.card.hash))
                    } else {
                        Some(format!("#report/{}", a.card.hash))
                    }
                });
                DestroyWindow(hwnd);
                if let Some(url) = action.filter(|s| !s.is_empty()) {
                    desktop::navigate(&url)
                }
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}
#[test]
fn missing_breaks_streak() {
    let (s, n) = record(
        ["胜利", "", "胜利", "平局", "失败"]
            .into_iter()
            .map(String::from),
    );
    assert_eq!(n, 1);
    assert!(s.contains("50.0%"));
    assert_eq!(number(103005), "103,005");
}
