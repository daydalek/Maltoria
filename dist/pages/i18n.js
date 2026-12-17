(function () {
  const LANG_STORAGE_KEY = 'maltoria-lang';

  const HOME_I18N = {
    'zh-Hans': {
      nav_showcase: '界面', nav_runtimes: '执行引擎', nav_translate: '翻译', nav_metadata: '元数据', nav_download: '下载', nav_guide: '使用说明', nav_cta: '获取 v0.9.0',
      hero_dl: '下载 v0.9.0', hero_notes: '发行说明',
      sec_rt_title: '三种执行后端，一个统一书架。',
      rt_wine_body: '开箱即用的视觉小说定制 Wine 运行时。',
      rt_hitode_body: '绕过 Rosetta 2 的单进程 ARM64 即时翻译引擎。',
      rt_native_title: '通用原生引擎', rt_native_body: '零侵入托管原生引擎，统一刮削与画质增强。',
      sec_tr_title: '原生文本钩取，浮于画面之上。',
      sec_cat_title: '五源增量刮削与游玩记录。',
      source_bangumi: '作品资料与中文名', source_vndb: '视觉小说资料与别名', source_steam: '商店资料与封面', source_ymgal: '中文游戏资料', source_nextmoe: '游戏资料与封面', stat_example: '示例数据',
      stat_title: '游玩统计', stat_hours: '累计时长', stat_archived: '已归档', stat_streak: '最长连续（天）',
      dl_title: '获取 Maltoria', dl_guide: '阅读完整使用说明 →', dl_all: '全部版本 ↗',
      dl_mac: '下载 .zip', dl_mac_note: 'macOS 14+。首次打开如遇提示，请在「系统设置 → 隐私与安全性」中选择「仍要打开」。',
      dl_linux_note: '支持 Ubuntu 24.04+、Fedora 44+ 与通用 AppImage。',
      sec_credits: '致谢'
    },
    en: {
      nav_showcase: 'Interface', nav_runtimes: 'Runtimes', nav_translate: 'Translation', nav_metadata: 'Metadata', nav_download: 'Download', nav_guide: 'User Guide', nav_cta: 'Get v0.9.0',
      hero_dl: 'Download v0.9.0', hero_notes: 'Release Notes',
      sec_rt_title: 'Three execution backends, one unified shelf.',
      rt_wine_body: 'Custom Wine runtime tailored for visual novels out of the box.',
      rt_hitode_body: 'Single-process ARM64 JIT engine bypassing Rosetta 2.',
      rt_native_title: 'Native Engines', rt_native_body: 'Non-intrusive native hosting with unified scraping and upscaling.',
      sec_tr_title: 'Native text hooking, floating over the screen.',
      sec_cat_title: 'Five-source scraping and play history.',
      source_bangumi: 'Titles and Chinese names', source_vndb: 'Visual novels and aliases', source_steam: 'Store details and artwork', source_ymgal: 'Chinese game metadata', source_nextmoe: 'Game details and artwork', stat_example: 'Example data',
      stat_title: 'Playtime', stat_hours: 'Total Hours', stat_archived: 'Archived', stat_streak: 'Best Streak (d)',
      dl_title: 'Get Maltoria', dl_guide: 'Read User Guide →', dl_all: 'All Releases ↗',
      dl_mac: 'Download .zip', dl_mac_note: 'macOS 14+. If Gatekeeper blocks first launch, open System Settings → Privacy & Security → Open Anyway.',
      dl_linux_note: 'Supports Ubuntu 24.04+, Fedora 44+, and portable AppImage.',
      sec_credits: 'Credits'
    },
    ja: {
      nav_showcase: '画面', nav_runtimes: '実行エンジン', nav_translate: '翻訳', nav_metadata: 'メタデータ', nav_download: '入手', nav_guide: '使い方ガイド', nav_cta: 'v0.9.0 を入手',
      hero_dl: 'v0.9.0 をダウンロード', hero_notes: 'リリースノート',
      sec_rt_title: '3つの実行バックエンド、ひとつの本棚。',
      rt_wine_body: 'ビジュアルノベル向けに調整された専用 Wine ランタイム。',
      rt_hitode_body: 'Rosetta 2 を介さない単一プロセス ARM64 JIT エンジン。',
      rt_native_title: 'ネイティブエンジン', rt_native_body: '既存作品に手を加えず、取得と超解像を一元管理。',
      sec_tr_title: 'ネイティブテキスト抽出、画面上にリアルタイム表示。',
      sec_cat_title: '5ソース取得とプレイ記録。',
      source_bangumi: '作品情報と中国語タイトル', source_vndb: 'ノベル作品情報と別名', source_steam: 'ストア情報とカバー', source_ymgal: '中国語のゲーム情報', source_nextmoe: 'ゲーム情報とカバー', stat_example: 'サンプルデータ',
      stat_title: 'プレイ統計', stat_hours: '合計時間', stat_archived: '登録済み', stat_streak: '最長連続（日）',
      dl_title: 'Maltoria を入手', dl_guide: '使い方ガイドを読む →', dl_all: '全バージョン ↗',
      dl_mac: '.zip をダウンロード', dl_mac_note: 'macOS 14+。初回警告時は「システム設定 → プライバシーとセキュリティ → このまま開く」を選択。',
      dl_linux_note: 'Ubuntu 24.04+、Fedora 44+、汎用 AppImage に対応。',
      sec_credits: '謝辞'
    },
    ko: {
      nav_showcase: '인터페이스', nav_runtimes: '실행 엔진', nav_translate: '번역', nav_metadata: '메타데이터', nav_download: '다운로드', nav_guide: '사용 설명서', nav_cta: 'v0.9.0 받기',
      hero_dl: 'v0.9.0 다운로드', hero_notes: '릴리스 노트',
      sec_rt_title: '세 가지 실행 백엔드, 하나의 서재.',
      rt_wine_body: '비주얼 노벨에 맞춘 전용 Wine 런타임.',
      rt_hitode_body: 'Rosetta 2를 우회하는 단일 프로세스 ARM64 JIT 엔진.',
      rt_native_title: '네이티브 엔진', rt_native_body: '비침투 네이티브 실행과 통합 스크래핑·업스케일링.',
      sec_tr_title: '네이티브 텍스트 후킹, 화면 위 실시간 자막.',
      sec_cat_title: '5대 소스 수집 및 플레이 기록.',
      source_bangumi: '작품 정보와 중국어 제목', source_vndb: '비주얼 노벨 정보와 별칭', source_steam: '상점 정보와 표지', source_ymgal: '중국어 게임 정보', source_nextmoe: '게임 정보와 표지', stat_example: '예시 데이터',
      stat_title: '플레이 통계', stat_hours: '누적 시간', stat_archived: '보관됨', stat_streak: '최장 연속(일)',
      dl_title: 'Maltoria 다운로드', dl_guide: '사용 설명서 보기 →', dl_all: '모든 버전 ↗',
      dl_mac: '.zip 다운로드', dl_mac_note: 'macOS 14+. 첫 실행 시 차단되면 시스템 설정 → 개인정보 보호 및 보안 → 확인 없이 열기를 선택하세요.',
      dl_linux_note: 'Ubuntu 24.04+, Fedora 44+ 및 AppImage 지원.',
      sec_credits: '크레딧'
    },
    fr: {
      nav_showcase: 'Interface', nav_runtimes: 'Moteurs', nav_translate: 'Traduction', nav_metadata: 'Métadonnées', nav_download: 'Télécharger', nav_guide: 'Guide', nav_cta: 'Obtenir v0.9.0',
      hero_dl: 'Télécharger v0.9.0', hero_notes: 'Notes de version',
      sec_rt_title: 'Trois moteurs d’exécution, une bibliothèque unifiée.',
      rt_wine_body: 'Runtime Wine dédié aux visual novels, prêt à l’emploi.',
      rt_hitode_body: 'Moteur JIT ARM64 monoprocessus contournant Rosetta 2.',
      rt_native_title: 'Moteurs natifs', rt_native_body: 'Hébergement natif non intrusif avec métadonnées et upscaling.',
      sec_tr_title: 'Capture de texte native, flottant à l’écran.',
      sec_cat_title: 'Collecte 5 sources et historique de jeu.',
      source_bangumi: 'Fiches et titres chinois', source_vndb: 'Visual novels et alias', source_steam: 'Fiches et images du magasin', source_ymgal: 'Fiches de jeux en chinois', source_nextmoe: 'Fiches et images de jeux', stat_example: 'Exemple',
      stat_title: 'Statistiques', stat_hours: 'Heures', stat_archived: 'Archivés', stat_streak: 'Série max (j)',
      dl_title: 'Obtenir Maltoria', dl_guide: 'Lire le guide →', dl_all: 'Toutes les versions ↗',
      dl_mac: 'Télécharger .zip', dl_mac_note: 'macOS 14+. Si Gatekeeper bloque l’ouverture, utilisez Réglages Système → Confidentialité et sécurité → Ouvrir quand même.',
      dl_linux_note: 'Compatible Ubuntu 24.04+, Fedora 44+ et AppImage.',
      sec_credits: 'Crédits'
    },
    es: {
      nav_showcase: 'Interfaz', nav_runtimes: 'Motores', nav_translate: 'Traducción', nav_metadata: 'Metadatos', nav_download: 'Descargar', nav_guide: 'Guía', nav_cta: 'Obtener v0.9.0',
      hero_dl: 'Descargar v0.9.0', hero_notes: 'Notas de versión',
      sec_rt_title: 'Tres motores de ejecución, una biblioteca unificada.',
      rt_wine_body: 'Runtime Wine personalizado para novelas visuales listo para usar.',
      rt_hitode_body: 'Motor JIT ARM64 de un proceso sin Rosetta 2.',
      rt_native_title: 'Motores nativos', rt_native_body: 'Ejecución nativa no intrusiva con metadatos y reescalado.',
      sec_tr_title: 'Captura nativa de texto sobre la pantalla.',
      sec_cat_title: 'Metadatos de 5 fuentes e historial de juego.',
      source_bangumi: 'Fichas y títulos en chino', source_vndb: 'Novelas visuales y alias', source_steam: 'Datos y portadas de la tienda', source_ymgal: 'Datos de juegos en chino', source_nextmoe: 'Datos y portadas de juegos', stat_example: 'Datos de ejemplo',
      stat_title: 'Estadísticas', stat_hours: 'Horas', stat_archived: 'Archivados', stat_streak: 'Racha máx. (d)',
      dl_title: 'Obtener Maltoria', dl_guide: 'Leer la guía →', dl_all: 'Todas las versiones ↗',
      dl_mac: 'Descargar .zip', dl_mac_note: 'macOS 14+. Si Gatekeeper bloquea el inicio, ve a Ajustes del Sistema → Privacidad y seguridad → Abrir de todos modos.',
      dl_linux_note: 'Compatible con Ubuntu 24.04+, Fedora 44+ y AppImage.',
      sec_credits: 'Créditos'
    },
    it: {
      nav_showcase: 'Interfaccia', nav_runtimes: 'Motori', nav_translate: 'Traduzione', nav_metadata: 'Metadati', nav_download: 'Scarica', nav_guide: 'Guida', nav_cta: 'Scarica v0.9.0',
      hero_dl: 'Scarica v0.9.0', hero_notes: 'Note di rilascio',
      sec_rt_title: 'Tre backend di esecuzione, una libreria unificata.',
      rt_wine_body: 'Runtime Wine dedicato alle visual novel pronto all’uso.',
      rt_hitode_body: 'Motore JIT ARM64 a processo singolo senza Rosetta 2.',
      rt_native_title: 'Motori nativi', rt_native_body: 'Esecuzione nativa non invasiva con metadati e upscaling.',
      sec_tr_title: 'Cattura testo nativa, in sovrimpressione.',
      sec_cat_title: 'Metadati da 5 fonti e cronologia di gioco.',
      source_bangumi: 'Schede e titoli cinesi', source_vndb: 'Visual novel e alias', source_steam: 'Dati e copertine del negozio', source_ymgal: 'Dati di giochi in cinese', source_nextmoe: 'Dati e copertine dei giochi', stat_example: 'Dati di esempio',
      stat_title: 'Statistiche', stat_hours: 'Ore totali', stat_archived: 'Archiviati', stat_streak: 'Serie max (g)',
      dl_title: 'Ottieni Maltoria', dl_guide: 'Leggi la guida →', dl_all: 'Tutte le versioni ↗',
      dl_mac: 'Scarica .zip', dl_mac_note: 'macOS 14+. Se Gatekeeper blocca l’apertura, apri Impostazioni di Sistema → Privacy e sicurezza → Apri comunque.',
      dl_linux_note: 'Supporta Ubuntu 24.04+, Fedora 44+ e AppImage.',
      sec_credits: 'Crediti'
    },
    de: {
      nav_showcase: 'Oberfläche', nav_runtimes: 'Engines', nav_translate: 'Übersetzung', nav_metadata: 'Metadaten', nav_download: 'Download', nav_guide: 'Handbuch', nav_cta: 'v0.9.0 laden',
      hero_dl: 'v0.9.0 herunterladen', hero_notes: 'Release Notes',
      sec_rt_title: 'Drei Backends, ein gemeinsames Regal.',
      rt_wine_body: 'Angepasste Wine-Laufzeit für Visual Novels.',
      rt_hitode_body: 'Einprozess-ARM64-JIT-Engine ohne Rosetta 2.',
      rt_native_title: 'Native Engines', rt_native_body: 'Nicht-invasives natives Hosting mit Metadaten und Upscaling.',
      sec_tr_title: 'Natives Text-Hooking direkt über dem Bild.',
      sec_cat_title: '5-Quellen-Metadaten und Spielverlauf.',
      source_bangumi: 'Werke und chinesische Titel', source_vndb: 'Visual Novels und Aliasnamen', source_steam: 'Shopdaten und Cover', source_ymgal: 'Chinesische Spieldaten', source_nextmoe: 'Spieldaten und Cover', stat_example: 'Beispieldaten',
      stat_title: 'Spielzeit', stat_hours: 'Stunden', stat_archived: 'Archiviert', stat_streak: 'Längste Serie (T)',
      dl_title: 'Maltoria laden', dl_guide: 'Handbuch lesen →', dl_all: 'Alle Versionen ↗',
      dl_mac: '.zip laden', dl_mac_note: 'macOS 14+. Bei Gatekeeper-Warnung: Systemeinstellungen → Datenschutz & Sicherheit → Dennoch öffnen.',
      dl_linux_note: 'Unterstützt Ubuntu 24.04+, Fedora 44+ und AppImage.',
      sec_credits: 'Danksagung'
    },
    ru: {
      nav_showcase: 'Интерфейс', nav_runtimes: 'Движки', nav_translate: 'Перевод', nav_metadata: 'Метаданные', nav_download: 'Скачать', nav_guide: 'Руководство', nav_cta: 'Скачать v0.9.0',
      hero_dl: 'Скачать v0.9.0', hero_notes: 'Список изменений',
      sec_rt_title: 'Три бэкенда запуска, одна библиотека.',
      rt_wine_body: 'Специализированная среда Wine для визуальных новелл.',
      rt_hitode_body: 'Однопроцессный ARM64 JIT-движок в обход Rosetta 2.',
      rt_native_title: 'Нативные движки', rt_native_body: 'Неинвазивный нативный запуск с метаданными и апскейлингом.',
      sec_tr_title: 'Нативный перехват текста поверх экрана.',
      sec_cat_title: 'Сбор из 5 источников и история игры.',
      source_bangumi: 'Данные и китайские названия', source_vndb: 'Визуальные новеллы и имена', source_steam: 'Данные магазина и обложки', source_ymgal: 'Данные игр на китайском', source_nextmoe: 'Данные игр и обложки', stat_example: 'Пример данных',
      stat_title: 'Статистика', stat_hours: 'Всего часов', stat_archived: 'В библиотеке', stat_streak: 'Серия (дн.)',
      dl_title: 'Скачать Maltoria', dl_guide: 'Открыть руководство →', dl_all: 'Все релизы ↗',
      dl_mac: 'Скачать .zip', dl_mac_note: 'macOS 14+. При блокировке Gatekeeper откройте Системные настройки → Конфиденциальность и безопасность → Всё равно открыть.',
      dl_linux_note: 'Поддержка Ubuntu 24.04+, Fedora 44+ и AppImage.',
      sec_credits: 'Благодарности'
    }
  };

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

  function applyHomeLang(lang, persist) {
    const next = HOME_I18N[lang] ? lang : 'zh-Hans';
    const dict = HOME_I18N[next];
    document.documentElement.lang = next;
    const select = document.getElementById('lang-select');
    if (select) select.value = next;
    document.querySelectorAll('[data-i18n]').forEach((node) => {
      const key = node.dataset.i18n;
      if (key in dict) node.textContent = dict[key];
    });
    if (window.MaltoriaReplicas) {
      document.querySelectorAll('[data-mock]').forEach((node) => {
        node.textContent = window.MaltoriaReplicas.t(next, node.dataset.mock);
      });
      document.querySelectorAll('[data-mock-placeholder]').forEach((node) => {
        node.placeholder = window.MaltoriaReplicas.t(next, node.dataset.mockPlaceholder);
      });
      document.querySelectorAll('[data-mock-title]').forEach((node) => {
        const label = window.MaltoriaReplicas.t(next, node.dataset.mockTitle);
        node.title = label;
        if (node.hasAttribute('aria-label')) node.setAttribute('aria-label', label);
      });
    }
    if (persist) {
      try { localStorage.setItem(LANG_STORAGE_KEY, next); } catch {}
    }
    window.dispatchEvent(new CustomEvent('maltoria-lang', { detail: next }));
  }

  const select = document.getElementById('lang-select');
  if (select) {
    select.addEventListener('change', () => applyHomeLang(select.value, true));
  }
  applyHomeLang(detectInitialLang(), false);
})();
