(function () {
  const GAMES = [
    {
      id: 'demo001',
      title: '晴空与纸飞机',
      studio: 'Horizon Works',
      container: 'galgame',
      runtime: 'Wine',
      playtime: '18 小时 42 分钟',
      recent: '3 小时 15 分钟',
      lastPlayed: '2026-12-09',
      port: 'assets/port-1.jpg',
      land: 'assets/land-1.jpg',
      path: '/Games/galgame/demo001',
      desc: '沿海小镇的最后一个盛夏。在旧校舍天台拾起一封未署名的折纸信后，少年与青梅竹马小春踏上了寻找失落广播信号的旅途。'
    },
    {
      id: 'demo002',
      title: '星屑车站的午夜列车',
      studio: 'Atelier Demo',
      container: 'galgame',
      runtime: 'Wine',
      playtime: '14 小时 10 分钟',
      recent: '1 小时 20 分钟',
      lastPlayed: '2026-12-08',
      port: 'assets/port-2.jpg',
      land: 'assets/land-2.jpg',
      path: '/Games/galgame/demo002',
      desc: '仅在停电夜才出现的零点站台。登上列车的旅客各自怀揣着无法说出口的告别，车窗外流动的是被遗忘的四季记忆。'
    },
    {
      id: 'demo003',
      title: '白露书店日常',
      studio: 'Sakura Soft',
      container: 'galgame',
      runtime: 'Hitode ARM64',
      playtime: '22 小时 05 分钟',
      recent: '4 小时 05 分钟',
      lastPlayed: '2026-12-07',
      port: 'assets/port-3.jpg',
      land: 'assets/land-3.jpg',
      path: '/Games/galgame/demo003',
      desc: '藏在坡道尽头的旧书店「白露堂」。每逢雨天就会出现借阅同一本无字诗集的少女，一段温柔而缓慢的秋日物语由此展开。'
    },
    {
      id: 'demo004',
      title: '冬日天文台协奏曲',
      studio: 'Demo Studio',
      container: 'galgame',
      runtime: 'Wine',
      playtime: '9 小时 36 分钟',
      recent: '48 分钟',
      lastPlayed: '2026-12-06',
      port: 'assets/port-4.jpg',
      land: 'assets/land-4.jpg',
      path: '/Games/galgame/demo004',
      desc: '积雪封山的旧天文台里，社团仅剩的两名成员决定在闭馆前完成最后一次双星观测，并用录音带记录下整个冬天的对话。'
    },
    {
      id: 'demo005',
      title: '橘色电车与海风',
      studio: 'Horizon Works',
      container: 'galgame',
      runtime: 'Wine',
      playtime: '16 小时 18 分钟',
      recent: '2 小时 10 分钟',
      lastPlayed: '2026-12-05',
      port: 'assets/port-5.jpg',
      land: 'assets/land-5.jpg',
      path: '/Games/galgame/demo005',
      desc: '沿着海岸线缓缓行驶的单节橘色电车。每天放学后的十五分钟车程，串联起三名高中生关于毕业、音乐与远行的微小秘密。'
    },
    {
      id: 'demo006',
      title: '初夏温室的标本师',
      studio: 'Atelier Demo',
      container: 'galgame',
      runtime: 'Native Engine',
      playtime: '11 小时 50 分钟',
      recent: '1 小时 42 分钟',
      lastPlayed: '2026-12-04',
      port: 'assets/port-6.jpg',
      land: 'assets/land-6.jpg',
      path: '/Games/galgame/demo006',
      desc: '玻璃温室中培育着只在黄昏绽放的植物。实习标本师在整理前任留下的压花笔记时，发现每一页都对应着小镇过去的一桩悬案。'
    },
    {
      id: 'demo007',
      title: '梅雨季的阁楼电台',
      studio: 'Sakura Soft',
      container: 'galgame2',
      runtime: 'Wine',
      playtime: '7 小时 24 分钟',
      recent: '35 分钟',
      lastPlayed: '2026-12-03',
      port: 'assets/port-2.jpg',
      land: 'assets/land-3.jpg',
      path: '/Games/galgame2/demo007',
      desc: '连绵雨声中响起的短波电台。两位素未谋面的听众透过深夜频率交换日记，逐渐发现彼此竟生活在相隔十年的同一座城市。'
    },
    {
      id: 'demo008',
      title: '雾港灯塔守望者',
      studio: 'Demo Studio',
      container: 'galgame',
      runtime: 'Hitode ARM64',
      playtime: '12 小时 08 分钟',
      recent: '56 分钟',
      lastPlayed: '2026-12-01',
      port: 'assets/port-4.jpg',
      land: 'assets/land-1.jpg',
      path: '/Games/galgame/demo008',
      desc: '常年被海雾笼罩的离岛灯塔。新任守塔人与寄居在礁石边的神秘画师共同度过七个满月之夜，拼凑出沉船年代的真实历史。'
    },
    {
      id: 'demo009',
      title: '樱坂咖啡馆的第四张桌子',
      studio: 'Horizon Works',
      container: 'galgame',
      runtime: 'Wine',
      playtime: '6 小时 45 分钟',
      recent: '24 分钟',
      lastPlayed: '2026-11-29',
      port: 'assets/port-5.jpg',
      land: 'assets/land-4.jpg',
      path: '/Games/galgame/demo009',
      desc: '临窗第四张木桌总是留给写信的人。在手冲咖啡与黑胶唱片的香气里，五段看似独立的短篇故事在年末雪夜悄然交汇。'
    },
    {
      id: 'demo010',
      title: '回声森林的木偶剧场',
      studio: 'Atelier Demo',
      container: 'galgame2',
      runtime: 'Wine',
      playtime: '8 小时 12 分钟',
      recent: '18 分钟',
      lastPlayed: '2026-11-26',
      port: 'assets/port-6.jpg',
      land: 'assets/land-2.jpg',
      path: '/Games/galgame2/demo010',
      desc: '森林深处只在秋分开放的露天剧场。失忆的提线木偶师在排演最后一幕剧目时，听见了观众席传来的熟悉呼唤。'
    },
    {
      id: 'demo011',
      title: '向日葵田的胶片日记',
      studio: 'Sakura Soft',
      container: 'galgame',
      runtime: 'Native Engine',
      playtime: '15 小时 30 分钟',
      recent: '1 小时 05 分钟',
      lastPlayed: '2026-11-24',
      port: 'assets/port-1.jpg',
      land: 'assets/land-5.jpg',
      path: '/Games/galgame/demo011',
      desc: '一卷仅剩十二张底片的旧相机。为了留住即将迁建的故乡车站，摄影社成员决定在八月结束前拍下十二个最珍贵的瞬间。'
    },
    {
      id: 'demo012',
      title: '雪国钟表匠的遗愿',
      studio: 'Demo Studio',
      container: 'galgame2',
      runtime: 'Hitode ARM64',
      playtime: '10 小时 19 分钟',
      recent: '42 分钟',
      lastPlayed: '2026-11-20',
      port: 'assets/port-3.jpg',
      land: 'assets/land-6.jpg',
      path: '/Games/galgame2/demo012',
      desc: '停摆三十年的广场大钟重新发出齿轮声。继承钟表工坊的学徒带着发条钥匙，在暴风雪降临前寻访散落全镇的五位见证人。'
    }
  ];

  const VIEW_ORDER = ['immersive', 'gallery', 'grid', 'list-single', 'list-dual'];
  const VIEW_LABELS = {
    immersive: '沉浸',
    gallery: '画廊',
    grid: '网格',
    'list-single': '列表',
    'list-dual': '列表'
  };

  const state = {
    view: 'immersive',
    container: 'all',
    search: '',
    selectedId: 'demo001',
    gridCols: 5
  };

  const gpuiWindow = document.getElementById('gpuiWindow');
  const canvas = document.getElementById('gpuiCanvas');
  const viewLabel = document.getElementById('gpuiViewLabel');
  const listSubmode = document.getElementById('gpuiListSubmode');
  const gridSliderWrap = document.getElementById('gpuiGridSliderWrap');
  const gridSlider = document.getElementById('gpuiGridSlider');
  const searchInput = document.getElementById('gpuiSearchInput');
  const detailModal = document.getElementById('gpuiDetailModal');
  const detailCard = document.getElementById('gpuiDetailCard');

  const themeToggleBtn = document.getElementById('gpuiThemeToggle');
  if (themeToggleBtn && gpuiWindow) {
    themeToggleBtn.addEventListener('click', () => {
      gpuiWindow.classList.toggle('dark');
    });
  }

  function getFiltered() {
    const q = state.search.trim().toLowerCase();
    return GAMES.filter(g => {
      const matchC = state.container === 'all' || g.container === state.container;
      const matchQ = !q || g.title.toLowerCase().includes(q) || g.studio.toLowerCase().includes(q) || g.runtime.toLowerCase().includes(q);
      return matchC && matchQ;
    });
  }

  function ensureSelected(list) {
    if (!list.length) return null;
    const found = list.find(g => g.id === state.selectedId);
    if (found) return found;
    state.selectedId = list[0].id;
    return list[0];
  }

  function syncControls() {
    viewLabel.textContent = VIEW_LABELS[state.view];
    listSubmode.classList.toggle('visible', state.view === 'list-single' || state.view === 'list-dual');
    gridSliderWrap.classList.toggle('visible', state.view === 'grid');
    document.querySelectorAll('.gpui-submode-btn').forEach(b => {
      b.classList.toggle('active', b.dataset.subview === state.view);
    });
  }

  function openDetail(game) {
    detailCard.innerHTML = `
      <div class="gpui-detail-banner" style="background-image:url('${game.land}')">
        <button class="gpui-detail-close" id="closeDetailBtn" aria-label="关闭">×</button>
      </div>
      <div class="gpui-detail-body">
        <div class="gpui-detail-top">
          <img src="${game.port}" alt="${game.title}" />
          <div>
            <h3 style="font-size:20px;font-weight:700;color:var(--gw-text);margin-bottom:4px;">${game.title}</h3>
            <div style="font-size:12px;color:var(--gw-text-muted);">${game.studio} · ${game.container} · ${game.runtime}</div>
          </div>
        </div>
        <p style="font-size:12.5px;line-height:1.7;color:var(--gw-text-2);margin-bottom:14px;">${game.desc}</p>
        <div style="display:flex;gap:8px;">
          <button class="gpui-btn-launch" type="button">▶ 启动</button>
          <button class="gpui-btn-pill" type="button">文 游戏翻译</button>
          <button class="gpui-btn-pill" type="button">打开目录</button>
        </div>
        <div class="gpui-detail-meta-grid">
          <div><span>运行环境</span><strong>${game.runtime}</strong></div>
          <div><span>累计游玩</span><strong>${game.playtime}</strong></div>
          <div><span>上次游玩</span><strong>${game.lastPlayed}</strong></div>
        </div>
      </div>
    `;
    detailModal.classList.add('open');
    document.getElementById('closeDetailBtn').addEventListener('click', () => {
      detailModal.classList.remove('open');
    });
  }

  detailModal.addEventListener('click', (e) => {
    if (e.target === detailModal) detailModal.classList.remove('open');
  });

  function render() {
    syncControls();
    const list = getFiltered();
    const active = ensureSelected(list);

    if (!list.length) {
      canvas.innerHTML = `<div style="display:flex;align-items:center;justify-content:center;height:100%;color:var(--gw-text-muted);font-size:13px;">没有匹配的作品</div>`;
      return;
    }

    if (state.view === 'immersive') {
      const featuredList = list.slice(0, 6);
      canvas.innerHTML = `
        <div class="view-immersive">
          <div class="imm-hero">
            <div class="imm-bg" style="background-image:url('${active.land}')"></div>
            <div class="imm-scrim"></div>
            <div class="imm-info">
              <div class="imm-title">${active.title}</div>
              <div class="imm-meta">${active.container} · ${active.runtime} · ${active.playtime}</div>
              <p class="imm-desc">${active.desc}</p>
              <div class="imm-actions">
                <button class="gpui-btn-launch" data-open-detail="${active.id}">▶ 启动</button>
                <button class="gpui-btn-pill" data-open-detail="${active.id}">ⓘ 详情</button>
                <button class="gpui-btn-pill" id="jumpLunaBtn">文 游戏翻译</button>
              </div>
            </div>
            <div class="imm-poster-wrap">
              <img src="${active.port}" alt="${active.title}" />
            </div>
            <div class="imm-dots">
              ${featuredList.map(g => `<button class="imm-dot ${g.id === active.id ? 'active' : ''}" data-select="${g.id}" aria-label="${g.title}"></button>`).join('')}
            </div>
          </div>
          <div class="imm-shelf">
            <div class="imm-shelf-head">
              <div class="imm-shelf-title">继续游玩<span>${list.length}</span></div>
            </div>
            <div class="imm-row">
              ${featuredList.map(g => `
                <div class="imm-mini-card ${g.id === active.id ? 'active' : ''}" data-select="${g.id}" title="${g.title}">
                  <img src="${g.port}" alt="${g.title}" />
                </div>
              `).join('')}
            </div>
          </div>
        </div>
      `;
    } else if (state.view === 'gallery') {
      canvas.innerHTML = `
        <div class="view-gallery">
          <div class="gal-left">
            <div class="gal-head">全部游戏<span>${list.length}</span></div>
            <div class="gal-grid">
              ${list.map(g => `
                <div class="gal-card ${g.id === active.id ? 'active' : ''}" data-select="${g.id}">
                  <img src="${g.port}" alt="${g.title}" />
                  <div class="gal-card-label">${g.title}</div>
                </div>
              `).join('')}
            </div>
          </div>
          <aside class="gal-inspector">
            <div class="insp-banner">
              <img class="insp-thumb" src="${active.port}" alt="${active.title}" />
              <div>
                <div class="insp-title">${active.title}</div>
                <span class="insp-runtime-pill">⬡ ${active.runtime}</span>
              </div>
            </div>
            <div class="insp-cta-row">
              <button class="gpui-btn-launch" data-open-detail="${active.id}">▶ 启动</button>
              <button class="insp-icon-btn" data-open-detail="${active.id}" title="详情">ⓘ</button>
            </div>
            <p class="insp-desc">${active.desc}</p>
            <div class="insp-kv">
              <div class="insp-kv-row"><span>制作社</span><span>${active.studio}</span></div>
              <div class="insp-kv-row"><span>运行容器</span><span>${active.container}</span></div>
              <div class="insp-kv-row"><span>上次游玩</span><span>${active.lastPlayed}</span></div>
              <div class="insp-kv-row"><span>累计游玩</span><span>${active.playtime}</span></div>
              <div class="insp-kv-row"><span>近 7 天</span><span>${active.recent}</span></div>
              <div class="insp-kv-row"><span>安装位置</span><span>${active.path}</span></div>
            </div>
          </aside>
        </div>
      `;
    } else if (state.view === 'grid') {
      canvas.innerHTML = `
        <div class="view-grid">
          <div class="grid-cards" style="--grid-cols:${state.gridCols}">
            ${list.map(g => `
              <div class="grid-item" data-open-detail="${g.id}">
                <div class="grid-cover">
                  <img src="${g.port}" alt="${g.title}" />
                  <span class="grid-play-badge">▶</span>
                </div>
                <div class="grid-name">${g.title}</div>
              </div>
            `).join('')}
          </div>
        </div>
      `;
    } else if (state.view === 'list-single') {
      canvas.innerHTML = `
        <div class="view-list">
          <div class="timeline-single">
            ${list.map(g => `
              <div class="tl-row ${g.id === active.id ? 'active' : ''}" data-select="${g.id}">
                <span class="tl-node"></span>
                <img class="tl-poster" src="${g.port}" alt="${g.title}" />
                <div class="tl-content">
                  <div class="tl-head">
                    <div>
                      <div class="tl-title">${g.title}</div>
                      <div class="tl-studio">${g.studio}</div>
                    </div>
                    <button class="gpui-btn-launch" data-open-detail="${g.id}">▶ 启动</button>
                  </div>
                  <div class="tl-chips">
                    <span>◷ ${g.lastPlayed}</span>
                    <span>⬡ ${g.container}</span>
                    <span>◔ ${g.playtime}</span>
                  </div>
                  <p class="tl-desc">${g.desc}</p>
                </div>
              </div>
            `).join('')}
          </div>
        </div>
      `;
    } else if (state.view === 'list-dual') {
      const leftItems = list.filter((_, i) => i % 2 === 0);
      const rightItems = list.filter((_, i) => i % 2 === 1);
      const renderCard = (g) => `
        <div class="dual-card ${g.id === active.id ? 'active' : ''}" data-select="${g.id}">
          <img src="${g.port}" alt="${g.title}" />
          <div class="tl-content">
            <div class="tl-head">
              <div class="tl-title" style="font-size:14px;">${g.title}</div>
              <button class="gpui-btn-pill" style="padding:4px 10px;font-size:11px;" data-open-detail="${g.id}">▶ 启动</button>
            </div>
            <div class="tl-chips" style="margin-bottom:6px;">
              <span>${g.lastPlayed}</span>
              <span>${g.container}</span>
            </div>
            <p class="tl-desc">${g.desc}</p>
          </div>
        </div>
      `;
      canvas.innerHTML = `
        <div class="view-list">
          <div class="timeline-dual">
            <div class="dual-col left">${leftItems.map(renderCard).join('')}</div>
            <div></div>
            <div class="dual-col right">${rightItems.map(renderCard).join('')}</div>
          </div>
        </div>
      `;
    }

    canvas.querySelectorAll('[data-select]').forEach(el => {
      el.addEventListener('click', (e) => {
        if (e.target.closest('[data-open-detail]')) return;
        state.selectedId = el.dataset.select;
        render();
      });
    });

    canvas.querySelectorAll('[data-open-detail]').forEach(el => {
      el.addEventListener('click', (e) => {
        e.stopPropagation();
        const g = GAMES.find(item => item.id === el.dataset.openDetail);
        if (g) openDetail(g);
      });
    });

    const jumpLuna = document.getElementById('jumpLunaBtn');
    if (jumpLuna) {
      jumpLuna.addEventListener('click', () => {
        document.getElementById('lunahook').scrollIntoView({ behavior: 'smooth' });
      });
    }
  }

  document.getElementById('gpuiViewCycle').addEventListener('click', () => {
    const idx = VIEW_ORDER.indexOf(state.view);
    state.view = VIEW_ORDER[(idx + 1) % VIEW_ORDER.length];
    render();
  });

  document.querySelectorAll('.gpui-submode-btn').forEach(btn => {
    btn.addEventListener('click', () => {
      state.view = btn.dataset.subview;
      render();
    });
  });

  gridSlider.addEventListener('input', (e) => {
    state.gridCols = Number(e.target.value);
    render();
  });

  document.querySelectorAll('[data-container]').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('[data-container]').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      state.container = btn.dataset.container;
      render();
    });
  });

  document.getElementById('navStatsJump').addEventListener('click', () => {
    document.getElementById('metadata').scrollIntoView({ behavior: 'smooth' });
  });

  document.getElementById('navLauncherJump').addEventListener('click', () => {
    document.getElementById('runtimes').scrollIntoView({ behavior: 'smooth' });
  });

  searchInput.addEventListener('input', (e) => {
    state.search = e.target.value;
    render();
  });

  render();

  /* Pure Draggable & Resizable Subtitle Overlay */
  const stage = document.getElementById('lunaStage');
  const overlay = document.getElementById('lunaOverlay');
  const resizeHandle = document.getElementById('lunaResize');

  let dragging = false;
  let resizing = false;
  let startX = 0, startY = 0, origLeft = 0, origTop = 0, origW = 0;

  overlay.addEventListener('pointerdown', (e) => {
    if (e.target === resizeHandle) return;
    dragging = true;
    const rect = overlay.getBoundingClientRect();
    const sRect = stage.getBoundingClientRect();
    startX = e.clientX;
    startY = e.clientY;
    origLeft = rect.left - sRect.left;
    origTop = rect.top - sRect.top;
    overlay.setPointerCapture(e.pointerId);
  });

  resizeHandle.addEventListener('pointerdown', (e) => {
    e.stopPropagation();
    resizing = true;
    startX = e.clientX;
    origW = overlay.getBoundingClientRect().width;
    resizeHandle.setPointerCapture(e.pointerId);
  });

  window.addEventListener('pointermove', (e) => {
    const sRect = stage.getBoundingClientRect();
    if (dragging) {
      const dx = e.clientX - startX;
      const dy = e.clientY - startY;
      const maxL = sRect.width - overlay.offsetWidth - 8;
      const maxT = sRect.height - overlay.offsetHeight - 8;
      overlay.style.left = Math.max(8, Math.min(maxL, origLeft + dx)) + 'px';
      overlay.style.top = Math.max(8, Math.min(maxT, origTop + dy)) + 'px';
    } else if (resizing) {
      const dx = e.clientX - startX;
      overlay.style.width = Math.max(260, Math.min(sRect.width - 28, origW + dx)) + 'px';
    }
  });

  window.addEventListener('pointerup', () => {
    dragging = false;
    resizing = false;
  });

  /* Monochrome Charcoal Playtime Heatmap */
  const hmGrid = document.getElementById('heatmapGrid');
  const pattern = [0,1,2,0,3,4,2,0,1,1,2,3,2,1,0,0,2,3,4,3,1,0,1,2,3,2,4,3,1,0,1,2,2,4,3];
  for (let i = 0; i < 26 * 7; i++) {
    const cell = document.createElement('div');
    const lvl = pattern[(i * 7 + (i % 5)) % pattern.length];
    cell.className = 'hm-cell' + (lvl ? ' l' + lvl : '');
    hmGrid.appendChild(cell);
  }
})();
