/* 历史笔记样式回归：在每个 iframe 的渲染结果上执行 A1–A11 断言（由 run_regression.py 注入）。
   window.__SPECS__: [{id, side, stage, w, h, night, docB64}]
   结果写入 <pre id="__res__"> 的 JSON。 */
(async function () {
  const out = { ok: true, note: {}, cases: {} };
  const frames = {};
  const specs = window.__SPECS__ || [];
  const decode = (b64) => new TextDecoder('utf-8').decode(Uint8Array.from(atob(b64), c => c.charCodeAt(0)));
  const host = document.getElementById('frames');
  await Promise.all(specs.map((spec) => new Promise((resolve) => {
    const ifr = document.createElement('iframe');
    ifr.style.width = spec.w + 'px';
    ifr.style.height = spec.h + 'px';
    ifr.style.border = '0';
    ifr.onload = () => resolve();
    ifr.srcdoc = decode(spec.docB64);
    host.appendChild(ifr);
    frames[spec.id] = ifr;
  })));
  // 等图片/字体稳定一点
  await new Promise((r) => setTimeout(r, 120));

  const parseColor = (c) => {
    const m = String(c || '').match(/rgba?\(([^)]+)\)/);
    if (!m) return null;
    const p = m[1].split(',').map((x) => parseFloat(x));
    return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1];
  };
  const lum = (c) => {
    const p = parseColor(c);
    if (!p || p[3] === 0) return null;
    const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); };
    return 0.2126 * f(p[0]) + 0.7152 * f(p[1]) + 0.0722 * f(p[2]);
  };
  const contrast = (c1, c2) => {
    const l1 = lum(c1), l2 = lum(c2);
    if (l1 == null || l2 == null) return null;
    const a = Math.max(l1, l2), b = Math.min(l1, l2);
    return (a + 0.05) / (b + 0.05);
  };
  const near = (a, b, tol) => Math.abs(a - b) <= (tol == null ? 0.6 : tol);
  const lh = (st) => (st.lineHeight === 'normal' ? null : parseFloat(st.lineHeight));

  function analyze(win, doc, spec) {
    const fails = [];
    const metrics = { inlineColors: [], tokens: {}, imgs: { ok: 0, broken: 0, emptyHidden: 0, emptyVisible: 0 } };
    const add = (id, ok, detail) => { if (!ok) fails.push({ id, detail: String(detail || '').slice(0, 220) }); };
    const body = doc.body;
    if (!body) { add('A7', false, 'no body'); return { fails, metrics }; }
    const gcs = (el) => win.getComputedStyle(el);
    const sheet = doc.querySelector('.sheet');

    // A1 .b 类名冲突还原为正文
    doc.querySelectorAll('.sheet .q .b, .sheet .a .b, .sheet .q .a .b, .sheet .a .a .b').forEach((el) => {
      const st = gcs(el);
      const cont = el.closest('.q') || el.closest('.a') || el.parentElement;
      const cst = gcs(cont);
      add('A1', near(parseFloat(st.fontSize), parseFloat(cst.fontSize)), `.b font-size ${st.fontSize} != 容器 ${cst.fontSize}`);
      add('A1', st.fontStyle === 'normal', `.b font-style ${st.fontStyle}`);
      add('A1', parseFloat(st.borderTopWidth) === 0, `.b border-top ${st.borderTopWidth}`);
      add('A1', st.display === 'inline', `.b display ${st.display}`);
      add('A1', st.color === cst.color, `.b color ${st.color} != 容器 ${cst.color}`);
    });

    // A2 链接归一（含 marginnote3app:// 与内联 70% 字号）
    doc.querySelectorAll('.sheet a').forEach((a) => {
      const st = gcs(a);
      const pst = a.parentElement ? gcs(a.parentElement) : st;
      add('A2', st.textDecorationLine.indexOf('underline') === -1, `a 仍有下划线 ${st.textDecorationLine}`);
      add('A2', st.color === pst.color, `a color ${st.color} != parent ${pst.color}`);
      add('A2', near(parseFloat(st.fontSize), parseFloat(pst.fontSize)), `a font-size ${st.fontSize} != parent ${pst.fontSize}`);
    });
    doc.querySelectorAll('.meta a, .meta .src a, .source a').forEach((a) => {
      const st = gcs(a);
      add('A2', parseFloat(st.borderBottomWidth) === 0, `.meta/.src a 仍有下边框 ${st.borderBottomWidth}`);
    });

    // A3 内联字号不再缩小/放大正文
    doc.querySelectorAll('.sheet [style*="font-size"]').forEach((el) => {
      const st = gcs(el);
      const pst = el.parentElement ? gcs(el.parentElement) : st;
      add('A3', near(parseFloat(st.fontSize), parseFloat(pst.fontSize)), `[style*=font-size] ${st.fontSize} != parent ${pst.fontSize}`);
    });

    // A4 夜间可读：内联背景透明 / 内联颜色继承 / 正文对比度
    if (spec.night) {
      doc.querySelectorAll('.sheet [style*="background"]').forEach((el) => {
        const st = gcs(el);
        add('A4', st.backgroundColor === 'rgba(0, 0, 0, 0)' || st.backgroundColor === 'transparent', `night 内联背景未透明 ${st.backgroundColor}`);
      });
      doc.querySelectorAll('.sheet [style*="color"]').forEach((el) => {
        const st = gcs(el);
        const pst = el.parentElement ? gcs(el.parentElement) : st;
        add('A4', st.color === pst.color, `night 内联颜色未继承 ${st.color} != parent ${pst.color}`);
      });
    }
    const effBg = (el) => {
      let n = el;
      while (n && n.nodeType === 1) {
        const b = gcs(n).backgroundColor;
        if (b && b !== 'rgba(0, 0, 0, 0)' && b !== 'transparent') return b;
        n = n.parentElement;
      }
      return 'rgb(255, 255, 255)';
    };
    doc.querySelectorAll('.sheet .q, .sheet .a').forEach((el) => {
      let txt = '';
      el.childNodes.forEach((n) => { if (n.nodeType === 3) txt += n.textContent; });
      if (!txt.trim()) return;
      const st = gcs(el);
      const bg = effBg(el);
      const cr = contrast(st.color, bg);
      const size = parseFloat(st.fontSize);
      const bold = parseInt(st.fontWeight, 10) >= 700 || st.fontWeight === 'bold' || st.fontWeight === '600' && false;
      const large = size >= 24 || (bold && size >= 18.66);
      const need = large ? 3 : 4.5;
      add('A4', cr == null || cr >= need - 0.05, `对比度 ${cr == null ? '?' : cr.toFixed(2)} < ${need}（${st.color} on ${bg}, ${size}px）`);
    });

    // A5 旧容器 / <font>
    doc.querySelectorAll('.sheet font, .sheet .section, .sheet [class^="mbooks-"], .sheet [class^="mn-"]').forEach((el) => {
      const st = gcs(el);
      const pst = el.parentElement ? gcs(el.parentElement) : st;
      add('A5', parseFloat(st.borderTopWidth) === 0 && parseFloat(st.borderBottomWidth) === 0 && parseFloat(st.borderLeftWidth) === 0 && parseFloat(st.borderRightWidth) === 0, `旧容器 border ${st.borderTopWidth}/${st.borderBottomWidth}`);
      add('A5', st.backgroundColor === 'rgba(0, 0, 0, 0)', `旧容器 bg ${st.backgroundColor}`);
      add('A5', st.borderRadius === '0px', `旧容器 radius ${st.borderRadius}`);
      add('A5', near(parseFloat(st.fontSize), parseFloat(pst.fontSize)), `旧容器 font-size ${st.fontSize} != parent ${pst.fontSize}`);
      add('A5', st.color === pst.color, `旧容器 color ${st.color} != parent ${pst.color}`);
      const a = lh(st), b = lh(pst);
      add('A5', a == null || b == null || near(a, b, 1.0), `旧容器 line-height ${st.lineHeight} != parent ${pst.lineHeight}`);
    });

    // A6 断图 / 空占位折叠；有效图片可见且不超容器
    const sheetRect = (sheet || body).getBoundingClientRect();
    doc.querySelectorAll('.sheet img').forEach((im) => {
      const st = gcs(im);
      const src = (im.getAttribute('src') || '').trim();
      if (!src) {
        if (st.display === 'none') metrics.imgs.emptyHidden++;
        else { metrics.imgs.emptyVisible++; add('A6', false, '空 src 图片未折叠'); }
        return;
      }
      if (st.display === 'none') { add('A6', false, `有效图片被隐藏 ${src.slice(0, 50)}`); return; }
      if (im.naturalWidth === 0) metrics.imgs.broken++; else metrics.imgs.ok++;
      const r = im.getBoundingClientRect();
      add('A6', r.width <= sheetRect.width + 1.5, `图片超出容器 ${Math.round(r.width)} > ${Math.round(sheetRect.width)}`);
    });

    // A7 布局：无横向溢出 / 有可见内容的卡片尺寸正常
    const sw = Math.max(doc.documentElement.scrollWidth, body.scrollWidth || 0);
    add('A7', sw <= spec.w + 1, `横向溢出 scrollWidth ${sw} > viewport ${spec.w}`);
    const hasText = String(body.innerText || '').trim().length > 0;
    const hasImg = Array.from(doc.querySelectorAll('.sheet img')).some((im) => (im.getAttribute('src') || '').trim() && gcs(im).display !== 'none');
    const hasScript = doc.querySelectorAll('script').length > 0;
    if (hasText || hasImg) {
      const cr2 = body.getBoundingClientRect();
      add('A7', cr2.width > 20 && cr2.height > 8, `卡片尺寸异常 ${Math.round(cr2.width)}x${Math.round(cr2.height)}`);
    } else if (!hasScript) {
      metrics.blankBody = true;
    }

    // 指标：可见文本 token 计数（A8 用）
    const norm = (t) => String(t || '').replace(/\u00a0/g, ' ').replace(/\s+/g, ' ').trim();
    const text = norm(body.innerText);
    const toks = text ? text.split(' ') : [];
    const counted = {};
    toks.forEach((t) => { counted[t] = (counted[t] || 0) + 1; });
    metrics.tokens = counted;
    metrics.textLen = text.length;

    // 指标：浅色内联颜色（A9 正常类型不回归用）
    if (!spec.night) {
      doc.querySelectorAll('.sheet [style*="color"]').forEach((el) => {
        if ((el.getAttribute('style') || '').indexOf('background') === -1) metrics.inlineColors.push(gcs(el).color);
      });
    }
    return { fails, metrics };
  }

  const NOTE = {};
  for (const spec of specs) {
    const ifr = frames[spec.id];
    let res;
    try {
      res = analyze(ifr.contentWindow, ifr.contentDocument, spec);
    } catch (e) {
      res = { fails: [{ id: 'A7', detail: 'analyze error: ' + (e && e.message || e) }], metrics: {} };
    }
    (NOTE[spec.nid] = NOTE[spec.nid] || {}).cases = NOTE[spec.nid].cases || {};
    NOTE[spec.nid].cases[spec.id] = res;
  }
  out.note = NOTE;
  document.getElementById('__res__').textContent = JSON.stringify(out);
  host.remove();
})();
