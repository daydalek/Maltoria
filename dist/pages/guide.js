(function () {
  const LANG_STORAGE_KEY = 'maltoria-lang';
  let currentLang = 'zh-Hans';
  let currentPlatform = 'all';
  let tocObserver = null;

  function normalizeLang(raw) {
    if (!raw) return null;
    const s = String(raw).trim().toLowerCase().replace(/_/g, '-');
    if (s === 'zh' || s.startsWith('zh-')) return 'zh-Hans';
    const base = s.split('-')[0];
    if (['en', 'ja', 'ko', 'fr', 'es', 'it', 'de', 'ru'].includes(base)) return base;
    return null;
  }

  function detectInitialLang() {
    try {
      const fromUrl = normalizeLang(new URLSearchParams(location.search).get('lang'));
      if (fromUrl) return fromUrl;
    } catch {}
    try {
      const saved = normalizeLang(localStorage.getItem(LANG_STORAGE_KEY));
      if (saved) return saved;
    } catch {}
    const list = Array.isArray(navigator.languages) && navigator.languages.length
      ? navigator.languages
      : [navigator.language];
    for (const c of list) {
      const m = normalizeLang(c);
      if (m) return m;
    }
    return 'zh-Hans';
  }

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function appendLinkedText(parent, text) {
    const pattern = /\[([^\]]+)\]\(([^)]+)\)/g;
    let last = 0;
    let match;
    while ((match = pattern.exec(text)) !== null) {
      if (match.index > last) parent.appendChild(document.createTextNode(text.slice(last, match.index)));
      const a = el('a');
      a.href = match[2];
      a.target = '_blank';
      a.rel = 'noopener';
      a.style.textDecoration = 'underline';
      a.style.textUnderlineOffset = '3px';
      a.textContent = match[1];
      parent.appendChild(a);
      last = match.index + match[0].length;
    }
    if (last < text.length) parent.appendChild(document.createTextNode(text.slice(last)));
  }

  function makeCopyBlock(cmdText, copyLabel, copiedLabel) {
    const box = el('div', 'cmd-block');
    const pre = el('pre', '', cmdText);
    const btn = el('button', 'copy-btn', copyLabel);
    btn.type = 'button';
    let timer = null;
    btn.addEventListener('click', () => {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(cmdText);
      }
      clearTimeout(timer);
      btn.textContent = copiedLabel;
      btn.classList.add('copied');
      timer = setTimeout(() => {
        btn.textContent = copyLabel;
        btn.classList.remove('copied');
      }, 1800);
    });
    box.append(pre, btn);
    return box;
  }

  function figureCaption(ch, index) {
    const captions = (typeof FIGURE_CAPTIONS !== 'undefined' && FIGURE_CAPTIONS[ch.id]) || {};
    const localized = captions[currentLang] || captions.en || [];
    return localized[index] || ch.title;
  }

  function makePlateFigure(src, caption, lazy) {
    const fig = document.createElement('figure');
    const frame = el('div', 'plate-frame');
    const mat = el('div', 'plate-mat');
    const link = el('a');
    link.href = src;
    link.target = '_blank';
    link.rel = 'noopener';
    const img = el('img');
    img.src = src;
    img.alt = caption;
    if (lazy) img.loading = 'lazy';
    link.appendChild(img);
    mat.appendChild(link);
    frame.appendChild(mat);
    fig.append(frame, el('figcaption', 'plate-cap', caption));
    return fig;
  }

  function applyPlatform(platform) {
    currentPlatform = platform;
    document.querySelectorAll('.plat-btn').forEach((btn) => {
      const active = btn.dataset.plat === platform;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-pressed', active ? 'true' : 'false');
    });
    document.querySelectorAll('[data-platform]').forEach((node) => {
      const target = node.dataset.platform;
      const show = platform === 'all' || target === platform;
      node.classList.toggle('platform-hidden', !show);
    });
    document.querySelectorAll('.rule-grid-2.plat-pair').forEach((grid) => {
      grid.style.gridTemplateColumns = platform === 'all' ? '' : '1fr';
    });
  }

  function renderGuide(lang, persist) {
    const next = typeof GUIDE_DATA !== 'undefined' && GUIDE_DATA[lang] ? lang : 'zh-Hans';
    currentLang = next;
    const data = GUIDE_DATA[next];

    document.documentElement.lang = next;
    document.title = data.doc_title;

    const select = document.getElementById('lang-select');
    if (select) select.value = next;

    document.querySelectorAll('[data-ui]').forEach((node) => {
      const key = node.dataset.ui;
      if (key in data.ui) node.textContent = data.ui[key];
    });

    if (persist) {
      try { localStorage.setItem(LANG_STORAGE_KEY, next); } catch {}
    }

    // TOC
    const tocList = document.getElementById('toc-list');
    tocList.replaceChildren();
    data.chapters.forEach((ch, idx) => {
      const li = document.createElement('li');
      const a = el('a', idx === 0 ? 'toc-link active' : 'toc-link');
      a.href = '#' + ch.id;
      a.dataset.tocId = ch.id;
      a.append(el('span', 'toc-num', ch.num), el('span', '', ch.toc));
      li.appendChild(a);
      tocList.appendChild(li);
    });

    // Chapters
    const root = document.getElementById('guide-root');
    root.replaceChildren();

    data.chapters.forEach((ch) => {
      const sec = el('article', 'chapter');
      sec.id = ch.id;

      const head = el('header', 'chapter-head');
      head.append(el('span', 'chapter-num', ch.num), el('h2', 'chapter-title', ch.title));
      sec.appendChild(head);

      if (ch.intro) {
        sec.appendChild(el('p', 'chapter-lead', ch.intro));
      }

      ch.blocks.forEach((b) => {
        if (b.type === 'plat_cards') {
          const grid = el('div', 'rule-grid-2 plat-pair');
          b.cards.forEach((c) => {
            const cell = el('div', 'rule-cell');
            cell.dataset.platform = c.plat;
            cell.append(
              el('div', 'rule-cell-kicker', c.meta),
              el('h3', 'rule-cell-title', c.title)
            );
            const ul = el('ul', 'bullet-list');
            c.bullets.forEach((line) => ul.appendChild(el('li', '', line)));
            cell.appendChild(ul);
            if (c.cmd) cell.appendChild(makeCopyBlock(c.cmd, data.ui.copy, data.ui.copied));
            grid.appendChild(cell);
          });
          sec.appendChild(grid);
        } else if (b.type === 'list') {
          if (b.heading) sec.appendChild(el('h3', 'subhead', b.heading));
          const ul = el('ul', 'bullet-list');
          b.items.forEach(([label, desc]) => {
            const li = document.createElement('li');
            li.append(el('strong', '', label + '：'), document.createTextNode(desc));
            ul.appendChild(li);
          });
          sec.appendChild(ul);
        } else if (b.type === 'sub') {
          if (b.heading) sec.appendChild(el('h3', 'subhead', b.heading));
          if (b.body) sec.appendChild(el('p', 'prose', b.body));
          if (b.items) {
            const ul = el('ul', 'bullet-list');
            b.items.forEach(([label, desc]) => {
              const li = document.createElement('li');
              li.append(el('strong', '', label + '：'), document.createTextNode(desc));
              ul.appendChild(li);
            });
            sec.appendChild(ul);
          }
        } else if (b.type === 'table') {
          const tw = el('div', 'table-wrap');
          const tbl = el('table', 'data-table');
          const thead = document.createElement('thead');
          const hr = document.createElement('tr');
          b.headers.forEach((h) => hr.appendChild(el('th', '', h)));
          thead.appendChild(hr);
          const tbody = document.createElement('tbody');
          b.rows.forEach((r) => {
            const tr = document.createElement('tr');
            r.forEach((cell, ci) => {
              const td = document.createElement('td');
              if (ci === 0) {
                const strong = el('strong');
                appendLinkedText(strong, cell);
                td.appendChild(strong);
              } else {
                appendLinkedText(td, cell);
              }
              tr.appendChild(td);
            });
            tbody.appendChild(tr);
          });
          tbl.append(thead, tbody);
          tw.appendChild(tbl);
          sec.appendChild(tw);
        } else if (b.type === 'note') {
          const box = el('div', 'note-box');
          box.append(el('strong', '', b.title + '：'), document.createTextNode(b.body));
          sec.appendChild(box);
        }
      });

      // Keep existing chapter screenshots inside double-mat plate frames
      const figs = (typeof CHAPTER_FIGURES !== 'undefined' && CHAPTER_FIGURES[ch.id]) || [];
      if (figs.length === 1) {
        const wrap = el('div', 'figure-single');
        wrap.appendChild(makePlateFigure(figs[0], figureCaption(ch, 0), true));
        sec.appendChild(wrap);
      } else if (figs.length > 1) {
        const grid = el('div', 'figure-grid');
        figs.forEach((src, i) => {
          grid.appendChild(makePlateFigure(src, figureCaption(ch, i), i > 0));
        });
        sec.appendChild(grid);
      }

      if (ch.id === 'troubleshooting' && typeof TROUBLESHOOTING_FIGURES !== 'undefined') {
        const grid = el('div', 'figure-grid');
        TROUBLESHOOTING_FIGURES.forEach((item) => {
          const cap = item[currentLang] || item.en;
          grid.appendChild(makePlateFigure(item.src, cap, true));
        });
        sec.appendChild(grid);
      }

      root.appendChild(sec);
    });

    applyPlatform(currentPlatform);

    // Scroll-spy
    if (tocObserver) tocObserver.disconnect();
    const chapters = Array.from(document.querySelectorAll('.chapter[id]'));
    const tocLinks = Array.from(document.querySelectorAll('#toc-list .toc-link'));
    if ('IntersectionObserver' in window && chapters.length) {
      tocObserver = new IntersectionObserver(
        (entries) => {
          const visible = entries
            .filter((e) => e.isIntersecting)
            .sort((a, b) => a.boundingClientRect.top - b.boundingClientRect.top);
          if (visible.length) {
            const activeId = visible[0].target.id;
            tocLinks.forEach((a) => a.classList.toggle('active', a.dataset.tocId === activeId));
          }
        },
        { rootMargin: '-84px 0px -65% 0px', threshold: 0.01 }
      );
      chapters.forEach((ch) => tocObserver.observe(ch));
    }
  }

  // Reading progress bar
  const progressBar = document.getElementById('readProgress');
  function updateProgress() {
    if (!progressBar) return;
    const scrollTop = window.scrollY || document.documentElement.scrollTop;
    const docHeight = document.documentElement.scrollHeight - window.innerHeight;
    const ratio = docHeight > 0 ? Math.min(100, Math.max(0, (scrollTop / docHeight) * 100)) : 0;
    progressBar.style.width = ratio + '%';
  }
  window.addEventListener('scroll', updateProgress, { passive: true });
  updateProgress();

  // Platform filter buttons
  document.querySelectorAll('.plat-btn').forEach((btn) => {
    btn.addEventListener('click', () => applyPlatform(btn.dataset.plat));
  });

  // Language switcher
  const langSelect = document.getElementById('lang-select');
  if (langSelect) {
    langSelect.addEventListener('change', () => renderGuide(langSelect.value, true));
  }

  renderGuide(detectInitialLang(), false);
})();
