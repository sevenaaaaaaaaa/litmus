//! 配色体系契约（docs/spec/design-system.md「配色体系 v2」）。
//!
//! 在 `cargo test` 里强制四件事，任何一屏都不用靠肉眼复核：
//! 1. 零 hex：tokens.css 全文、index.html 的 <style> 与静态标记不得出现 hex/rgb()/hsl() 色值；
//! 2. 明度阶梯：五级表面在两套主题下严格单调，且相邻级差足以被看见；
//! 3. WCAG AA：文字/强调/语义色对五级表面 ≥4.5:1，text-4 ≥3:1，on-accent ≥4.5:1——
//!    亮/暗 × 石蕊双色/经典蓝 四种组合全部覆盖；
//! 4. 显色五态（P1-06）：边对纸面 ≥3:1 且按「种子→已发布」递增；ink 压在 soft 底上
//!    ≥4.5:1；灰度与红绿色盲模拟后阶梯仍成立——颜色是第三信道，文字与图标才是前两道。
//!
//! 零依赖：oklch → sRGB、alpha 合成、相对亮度全部手写（公式见 CSS Color 4 / WCAG 2.2）。

use std::collections::HashMap;

const TOKENS: &str = include_str!("../web/tokens.css");
const INDEX: &str = include_str!("../web/field.html");

// ───────────── 解析 tokens.css ─────────────

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// 选择器 → 该块声明的自定义属性（只取顶层块，@font-face 等忽略）。
fn blocks(css: &str) -> Vec<(String, HashMap<String, String>)> {
    let css = strip_comments(css);
    let mut out = Vec::new();
    let mut rest = css.as_str();
    while let Some(open) = rest.find('{') {
        let sel = rest[..open].trim().rsplit('}').next().unwrap_or("").trim().to_string();
        // 找匹配的右括号（块内可能有括号嵌套的 color-mix(...)，但没有花括号）
        let close = rest[open..].find('}').map(|c| open + c).expect("unbalanced css");
        let body = &rest[open + 1..close];
        let mut decls = HashMap::new();
        for d in split_decls(body) {
            if let Some((k, v)) = d.split_once(':') {
                let k = k.trim();
                if k.starts_with("--") {
                    decls.insert(k.to_string(), v.trim().to_string());
                }
            }
        }
        out.push((sel, decls));
        rest = &rest[close + 1..];
    }
    out
}

/// 按分号切分声明，但忽略括号内的分号（理论上不会有，防御）。
fn split_decls(body: &str) -> Vec<String> {
    let (mut depth, mut cur, mut out) = (0i32, String::new(), Vec::new());
    for ch in body.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            ';' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(ch);
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Theme {
    Light,
    Dark,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Accent {
    Litmus,
    Blue,
}

/// 按 CSS 层叠顺序合成某主题 × 强调版本下的原语表。
fn palette(theme: Theme, accent: Accent) -> HashMap<String, String> {
    let all = blocks(TOKENS);
    let pick = |sel: &str| -> HashMap<String, String> {
        all.iter()
            .find(|(s, _)| s == sel)
            .unwrap_or_else(|| panic!("tokens.css 缺少选择器块：{sel}"))
            .1
            .clone()
    };
    let mut p = pick(r#":root,[data-theme="light"]"#);
    if theme == Theme::Dark {
        p.extend(pick(r#"[data-theme="dark"]"#));
    }
    if accent == Accent::Blue {
        p.extend(pick(r#"[data-accent="blue"]"#));
        if theme == Theme::Dark {
            p.extend(pick(r#"[data-theme="dark"][data-accent="blue"]"#));
        }
    }
    p
}

// ───────────── 颜色数学 ─────────────

#[derive(Clone, Copy, Debug)]
struct Rgba {
    lin: [f64; 3], // 线性 sRGB，已裁剪进色域
    a: f64,
}

/// oklch 三分量 + 透明度（派生色在分量层做，再一次性转 sRGB）
#[derive(Clone, Copy, Debug)]
struct OkParts {
    l: f64,
    c: f64,
    h: f64,
    a: f64,
}

fn parse_parts(v: &str) -> Option<OkParts> {
    let inner = v.trim().strip_prefix("oklch(")?.strip_suffix(')')?;
    let (main, alpha) = match inner.split_once('/') {
        Some((m, a)) => (m, a.trim().parse::<f64>().ok()?),
        None => (inner, 1.0),
    };
    let parts: Vec<&str> = main.split_whitespace().collect();
    if parts.len() != 3 {
        return None;
    }
    let l = parts[0].trim_end_matches('%').parse::<f64>().ok()? / 100.0;
    let c: f64 = parts[1].parse().ok()?;
    let h: f64 = parts[2].parse().ok()?;
    Some(OkParts { l, c, h, a: alpha })
}

fn oklch_to_rgba(p: OkParts) -> Rgba {
    let (l, c, h) = (p.l, p.c, p.h);
    let (a_, b_) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let l_ = l + 0.396_337_777_4 * a_ + 0.215_803_757_3 * b_;
    let m_ = l - 0.105_561_345_8 * a_ - 0.063_854_172_8 * b_;
    let s_ = l - 0.089_484_177_5 * a_ - 1.291_485_548_0 * b_;
    let (l3, m3, s3) = (l_.powi(3), m_.powi(3), s_.powi(3));
    let r = 4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3;
    let g = -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3;
    let b = -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701_0 * s3;
    Rgba { lin: [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)], a: p.a }
}

/// 解析 palette 里某 token 的最终 oklch 分量；支持相对派生
/// `oklch(from var(--base) L C H / A)`：分量可为字面通道 l/c/h 或 calc(l ± n) / calc(c * n)。
/// 派生色随基色走——主题只需覆盖基色，ink/soft/selected 自动跟随（LinKTo tokens-v3 的做法）。
fn resolve_parts(p: &HashMap<String, String>, v: &str, depth: usize) -> OkParts {
    assert!(depth < 8, "派生链过深或成环：{v}");
    let v = v.trim();
    if !v.contains("from var(") {
        return parse_parts(v).unwrap_or_else(|| panic!("必须是字面 oklch() 或 oklch(from …)：{v}"));
    }
    let inner = v
        .strip_prefix("oklch(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or_else(|| panic!("相对派生须为 oklch(from …)：{v}"));
    let (main, alpha) = match inner.split_once('/') {
        Some((m, a)) => (m, a.trim().parse::<f64>().unwrap_or_else(|_| panic!("alpha 须为字面量：{v}"))),
        None => (inner, 1.0),
    };
    let rest = main.trim_start_matches("from").trim_start();
    let close = rest.find(')').unwrap_or_else(|| panic!("var(…) 未闭合：{v}"));
    let base_name = rest[..close].trim_start_matches("var(").trim();
    let base_v = p.get(base_name).unwrap_or_else(|| panic!("派生基色 {base_name} 缺失：{v}"));
    let b = resolve_parts(p, base_v, depth + 1);
    // 分量切分：calc(...) 按括号整体成段（calc 内部允许空格），其余按空白
    let mut comps: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth_par = 0usize;
    for ch_char in rest[close + 1..].chars() {
        match ch_char {
            '(' => {
                depth_par += 1;
                cur.push(ch_char);
            }
            ')' => {
                depth_par -= 1;
                cur.push(ch_char);
                if depth_par == 0 && cur.starts_with("calc(") {
                    comps.push(std::mem::take(&mut cur));
                }
            }
            c if c.is_whitespace() && depth_par == 0 => {
                if !cur.is_empty() {
                    comps.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        comps.push(cur);
    }
    assert!(comps.len() == 3, "分量须三段 L C H：{v}");
    let ch = |spec: &str| -> f64 {
        let spec = spec.trim();
        match spec {
            "l" => b.l,
            "c" => b.c,
            "h" => b.h,
            _ => {
                let inner2 = spec
                    .strip_prefix("calc(")
                    .and_then(|s| s.strip_suffix(')'))
                    .unwrap_or_else(|| panic!("未知分量 {spec}：{v}"));
                let t: Vec<&str> = inner2.split_whitespace().collect();
                assert!(t.len() == 3, "calc 须形如 (l - .06)：{v}");
                let x: f64 = t[2].parse().unwrap_or_else(|_| panic!("calc 数字须字面量：{v}"));
                let base_of = match t[0] {
                    "l" => b.l,
                    "c" => b.c,
                    "h" => b.h,
                    _ => panic!("calc 通道仅 l/c/h：{v}"),
                };
                match t[1] {
                    "-" => base_of - x,
                    "+" => base_of + x,
                    "*" => base_of * x,
                    _ => panic!("calc 运算符仅 - + *：{v}"),
                }
            }
        }
    };
    OkParts { l: ch(&comps[0]), c: ch(&comps[1]), h: ch(&comps[2]), a: alpha }
}

fn enc(x: f64) -> f64 {
    if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}
fn dec(x: f64) -> f64 {
    if x <= 0.040_45 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}
/// 浏览器默认在 gamma 编码的 sRGB 空间做 alpha 合成。
fn over(fg: Rgba, bg: Rgba) -> Rgba {
    let mut lin = [0.0; 3];
    for i in 0..3 {
        lin[i] = dec(fg.a * enc(fg.lin[i]) + (1.0 - fg.a) * enc(bg.lin[i]));
    }
    Rgba { lin, a: 1.0 }
}
fn luminance(c: Rgba) -> f64 {
    0.2126 * c.lin[0] + 0.7152 * c.lin[1] + 0.0722 * c.lin[2]
}
fn contrast(a: Rgba, b: Rgba) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn color(p: &HashMap<String, String>, name: &str, ctx: &str) -> Rgba {
    let v = p.get(name).unwrap_or_else(|| panic!("[{ctx}] 缺少原语 {name}"));
    oklch_to_rgba(resolve_parts(p, v, 0))
}

#[derive(Clone, Copy, Debug)]
enum Cvd {
    Protan,
    Deutan,
}

/// Machado et al. 2009（severity 1.0）的红绿色盲矩阵，作用在线性 sRGB 上。
/// 用来回答一个具体问题：把颜色全去掉一档之后，五态还能不能按深浅读出顺序。
fn simulate_cvd(c: Rgba, kind: Cvd) -> Rgba {
    let m: [[f64; 3]; 3] = match kind {
        Cvd::Protan => [
            [0.152_286, 1.052_583, -0.204_868],
            [0.114_503, 0.786_281, 0.099_216],
            [-0.003_882, -0.048_116, 1.051_998],
        ],
        Cvd::Deutan => [
            [0.367_322, 0.860_646, -0.227_968],
            [0.280_085, 0.672_501, 0.047_413],
            [-0.011_820, 0.042_940, 0.968_881],
        ],
    };
    let mut out = [0.0; 3];
    for (i, row) in m.iter().enumerate() {
        out[i] = (row[0] * c.lin[0] + row[1] * c.lin[1] + row[2] * c.lin[2]).clamp(0.0, 1.0);
    }
    Rgba { lin: out, a: 1.0 }
}

/// 线性 sRGB → OKLab（Björn Ottosson）。色盲模拟后用它量两态还差多少。
fn oklab(c: Rgba) -> [f64; 3] {
    let [r, g, b] = c.lin;
    let l = 0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b;
    let m = 0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b;
    let s = 0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b;
    let (l, m, s) = (l.cbrt(), m.cbrt(), s.cbrt());
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

fn delta_e(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

const SURFACES: [&str; 5] = ["--bg-0", "--bg-1", "--surface-1", "--surface-2", "--surface-3"];
const COMBOS: [(Theme, Accent); 4] = [
    (Theme::Light, Accent::Litmus),
    (Theme::Light, Accent::Blue),
    (Theme::Dark, Accent::Litmus),
    (Theme::Dark, Accent::Blue),
];

// ───────────── 测试 ─────────────

#[test]
fn surfaces_form_a_visible_monotonic_ladder() {
    for theme in [Theme::Light, Theme::Dark] {
        let p = palette(theme, Accent::Litmus);
        let ctx = format!("{theme:?}");
        let lum: Vec<f64> = SURFACES.iter().map(|s| luminance(color(&p, s, &ctx))).collect();
        for w in lum.windows(2) {
            assert!(w[1] > w[0], "[{ctx}] 表面阶梯必须逐级变亮：{lum:?}");
        }
        // 暗色是主场景：相邻级差 ≥1.08:1 才能在截图里分辨（亮色靠阴影与边框补足，不强求）
        if theme == Theme::Dark {
            for (i, w) in lum.windows(2).enumerate() {
                let step = (w[1] + 0.05) / (w[0] + 0.05);
                assert!(step >= 1.08, "[dark] {} → {} 级差 {step:.3} 太小", SURFACES[i], SURFACES[i + 1]);
            }
        }
    }
}

#[test]
fn text_and_accents_pass_wcag_aa_on_every_surface() {
    let mut report = Vec::new();
    for (theme, accent) in COMBOS {
        let ctx = format!("{theme:?}/{accent:?}");
        let p = palette(theme, accent);
        let body = [
            "--text-1", "--text-2", "--text-3", "--accent", "--accent-strong", "--accent-2",
            "--accent-ink", "--accent-2-ink", "--ok-ink", "--warn-ink", "--danger-ink", "--info-ink",
            "--ok", "--warn", "--danger", "--info",
        ];
        for s in SURFACES {
            let bg = color(&p, s, &ctx);
            for f in body {
                let r = contrast(color(&p, f, &ctx), bg);
                if r < 4.5 {
                    report.push(format!("[{ctx}] {f} on {s} = {r:.2} < 4.5"));
                }
            }
            let r = contrast(color(&p, "--text-4", &ctx), bg);
            if r < 3.0 {
                report.push(format!("[{ctx}] --text-4 on {s} = {r:.2} < 3.0"));
            }
        }
        // 彩色文字压在自己的 -soft 底上（徽章/标签/选中态）：以最常见的承载面合成
        let host = color(&p, if theme == Theme::Dark { "--surface-1" } else { "--surface-3" }, &ctx);
        for (fg, soft) in [
            ("--accent-ink", "--accent-soft"),
            ("--accent-2-ink", "--accent-2-soft"),
            ("--ok-ink", "--ok-soft"),
            ("--warn-ink", "--warn-soft"),
            ("--danger-ink", "--danger-soft"),
            ("--info-ink", "--info-soft"),
            ("--accent", "--accent-soft"),
        ] {
            let bg = over(color(&p, soft, &ctx), host);
            let r = contrast(color(&p, fg, &ctx), bg);
            if r < 4.5 {
                report.push(format!("[{ctx}] {fg} on {soft} = {r:.2} < 4.5"));
            }
        }
        // 行选中底 --selected 上的正文（合成在承载面上，同 -soft 的用法）
        let sel_bg = over(color(&p, "--selected", &ctx), host);
        for f in ["--text-1", "--text-2", "--text-3"] {
            let r = contrast(color(&p, f, &ctx), sel_bg);
            if r < 4.5 {
                report.push(format!("[{ctx}] {f} on --selected = {r:.2} < 4.5"));
            }
        }
        for (fg, bg) in [("--on-accent", "--accent"), ("--on-accent-2", "--accent-2"), ("--on-accent", "--accent-strong"), ("--on-danger", "--danger")] {
            let r = contrast(color(&p, fg, &ctx), color(&p, bg, &ctx));
            if r < 4.5 {
                report.push(format!("[{ctx}] {fg} on {bg} = {r:.2} < 4.5"));
            }
        }
    }
    assert!(report.is_empty(), "WCAG AA 未通过：\n{}", report.join("\n"));
}

/// 五态顺序的唯一真相在 card-state.mjs：种子 → 有据 → 有张力 → 已定 → 已发布。
/// 这里只认 token 名，不复制文案。
const STATES: [&str; 5] = [
    "--state-seed",
    "--state-grounded",
    "--state-tension",
    "--state-settled",
    "--state-shipped",
];

#[test]
fn five_state_tokens_exist_in_both_themes() {
    let all = blocks(TOKENS);
    for sel in [r#":root,[data-theme="light"]"#, r#"[data-theme="dark"]"#] {
        let d = &all
            .iter()
            .find(|(s, _)| s == sel)
            .unwrap_or_else(|| panic!("tokens.css 缺少选择器块：{sel}"))
            .1;
        for s in STATES {
            for suffix in ["", "-soft", "-ink"] {
                let k = format!("{s}{suffix}");
                assert!(d.contains_key(&k), "[{sel}] 缺 {k}——暗色漏写会静默沿用亮色值");
            }
        }
    }
}

#[test]
fn five_state_edges_form_a_contrast_ladder() {
    for theme in [Theme::Light, Theme::Dark] {
        let ctx = format!("{theme:?}");
        let p = palette(theme, Accent::Litmus);
        let bg = color(&p, "--bg-1", &ctx);
        let mut prev = 0.0;
        for (i, s) in STATES.iter().enumerate() {
            let r = contrast(color(&p, s, &ctx), bg);
            assert!(r >= 3.0, "[{ctx}] {s} 对纸面 {r:.2} < 3.0（非文本 UI 下限）");
            if i > 0 {
                assert!(
                    r > prev + 0.15,
                    "[{ctx}] {s} 没有比上一态更实：{prev:.2} → {r:.2}；灰度下会糊成一条"
                );
            }
            prev = r;
        }
    }
}

#[test]
fn five_state_inks_pass_wcag_aa_on_their_soft_beds() {
    let mut report = Vec::new();
    for (theme, accent) in COMBOS {
        let ctx = format!("{theme:?}/{accent:?}");
        let p = palette(theme, accent);
        // soft 只做浅底：按最常用的承载面合成（亮色卡片 / 暗色面板）
        let host = color(
            &p,
            if theme == Theme::Dark { "--surface-1" } else { "--surface-3" },
            &ctx,
        );
        for s in STATES {
            let soft = format!("{s}-soft");
            let ink = format!("{s}-ink");
            let bg = over(color(&p, &soft, &ctx), host);
            let r = contrast(color(&p, &ink, &ctx), bg);
            if r < 4.5 {
                report.push(format!("[{ctx}] {ink} on {soft} = {r:.2} < 4.5"));
            }
        }
    }
    assert!(report.is_empty(), "显色五态 ink 未达标：\n{}", report.join("\n"));
}

#[test]
fn five_state_states_stay_distinguishable_under_cvd() {
    // 灰度下的顺序由上面的对比阶梯保证（contrast 只依赖亮度）。
    // 这里回答另一个问题：红绿色盲仍保留蓝黄轴，五态不必保持亮度顺序，
    // 但相邻两态必须还看得出差别，且每一态都不能糊进背景。
    let mut report = Vec::new();
    for kind in [Cvd::Protan, Cvd::Deutan] {
        for theme in [Theme::Light, Theme::Dark] {
            let ctx = format!("{theme:?}/{kind:?}");
            let p = palette(theme, Accent::Litmus);
            let bg = simulate_cvd(color(&p, "--bg-1", &ctx), kind);
            let mut prev: Option<([f64; 3], &str)> = None;
            for s in STATES {
                let c = simulate_cvd(color(&p, s, &ctx), kind);
                let r = contrast(c, bg);
                if r < 3.0 {
                    report.push(format!("[{ctx}] {s} 只剩 {r:.2} < 3.0"));
                }
                let lab = oklab(c);
                if let Some((pc, ps)) = prev {
                    let de = delta_e(pc, lab);
                    if de < 0.05 {
                        report.push(format!("[{ctx}] {ps} → {s} 色盲模拟下 ΔE={de:.3} < 0.05"));
                    }
                }
                prev = Some((lab, s));
            }
        }
    }
    assert!(report.is_empty(), "色盲模拟下五态分不开：\n{}", report.join("\n"));
}

#[test]
fn litmus_red_never_masquerades_as_danger() {
    // 石蕊红只做 AI/品牌显色；与危险色色相至少相隔 12°，免得"显色"被读成"报错"
    let hue = |v: &str| -> f64 { v.split_whitespace().nth(2).unwrap().trim_end_matches(')').parse().unwrap() };
    for theme in [Theme::Light, Theme::Dark] {
        let p = palette(theme, Accent::Litmus);
        let (a, d) = (hue(&p["--accent-2"]), hue(&p["--danger"]));
        let gap = (a - d).abs().min(360.0 - (a - d).abs());
        assert!(gap >= 12.0, "[{theme:?}] accent-2 h={a} 与 danger h={d} 太近");
    }
}

/// 在 `hay` 里找疑似色值的 hex / rgb() / hsl()。CSS 选择器里的 #id 不算（前一个字符是选择器语境）。
fn color_literals(hay: &str) -> Vec<String> {
    let b = hay.as_bytes();
    let mut hits = Vec::new();
    for (i, &c) in b.iter().enumerate() {
        if c == b'#' {
            let prev = if i == 0 { b' ' } else { b[i - 1] };
            // 值语境：冒号/逗号/括号/空格/等号引号之后；选择器 #id 前面是 { } , 换行 或行首空白+选择器
            if !matches!(prev, b':' | b'(' | b',' | b'"' | b'\'' | b' ') {
                continue;
            }
            let n = b[i + 1..].iter().take_while(|x| x.is_ascii_hexdigit()).count();
            let next = b.get(i + 1 + n).copied().unwrap_or(b' ');
            if matches!(n, 3 | 4 | 6 | 8) && !(next.is_ascii_alphanumeric() || next == b'-' || next == b'_') {
                // 选择器里 "a #abc{" 这种以空格开头的 id：看后面是不是紧跟 { 或 , 或 空格+{
                let tail = hay[i + 1 + n..].trim_start();
                if matches!(prev, b' ' | b',') && (tail.starts_with('{') || tail.starts_with(',') || tail.starts_with('.') || tail.starts_with(':')) {
                    continue;
                }
                hits.push(hay[i..i + 1 + n].to_string());
            }
        }
    }
    for f in ["rgb(", "rgba(", "hsl(", "hsla("] {
        let mut from = 0;
        while let Some(j) = hay[from..].find(f) {
            let at = from + j;
            let prev = if at == 0 { b' ' } else { b[at - 1] };
            if !prev.is_ascii_alphanumeric() && prev != b'-' {
                hits.push(hay[at..(at + 24).min(hay.len())].to_string());
            }
            from = at + f.len();
        }
    }
    hits
}

#[test]
fn zero_hex_in_tokens_and_shell_chrome() {
    let t = color_literals(&strip_comments(TOKENS));
    assert!(t.is_empty(), "tokens.css 出现非 oklch 色值：{t:?}");
    // field.html：<style> + 静态标记（到主脚本为止）。主脚本里的导出管线面向不支持 oklch 的外部渲染器
    // （公众号内联、导出 HTML 代码高亮），属于"出口格式"，不在壳的配色契约内。
    // 主脚本是最后一个带 data-cfasync 的 <script>（<head> 里那段「主题与桌面标记」也带同一个免优化标记）
    let end = INDEX.rfind("<script data-cfasync").expect("主脚本标记");
    let shell = strip_comments(&INDEX[..end]);
    let s = color_literals(&shell);
    assert!(s.is_empty(), "field.html 壳（样式与标记）出现非 oklch 色值：{s:?}");
}

#[test]
fn every_legacy_token_still_resolves() {
    // 旧名是预设/插件的 ABI：一个都不能少
    let all: HashMap<String, String> = blocks(TOKENS).into_iter().flat_map(|(_, d)| d).collect();
    for k in [
        "--bg", "--bg-soft", "--bg-deep", "--surface", "--surface-strong", "--fg", "--muted", "--faint",
        "--border", "--border-strong", "--border-soft", "--hover", "--hover-strong", "--accent",
        "--accent-strong", "--accent-soft", "--on-accent", "--ok", "--ok-soft", "--warn", "--warn-soft",
        "--danger", "--danger-soft", "--glass", "--glass-bright", "--glass-border", "--blob-a", "--blob-b",
        "--blob-c", "--shadow", "--shadow-sm", "--node-bg", "--node-bg-active", "--node-shadow", "--chat-bg",
        "--grid-dot", "--edge", "--edge-soft", "--col-bg", "--col-head", "--type-doc", "--type-capture",
        "--type-asset", "--type-query", "--axis",
        // v7.1 新增语义档（LinKTo 学习批）：ink 三档与选中底
        "--selected", "--accent-ink", "--accent-2-ink", "--ok-ink", "--warn-ink", "--danger-ink", "--info-ink",
    ] {
        assert!(all.contains_key(k), "旧 token {k} 丢失——预设与插件会静默失效");
    }
}
