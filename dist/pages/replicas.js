(function (global) {
  const LANGS = ['zh-Hans', 'en', 'ja', 'ko', 'fr', 'es', 'it', 'de', 'ru'];

  const I18N = {
    'zh-Hans': {
      library: '游戏库', stats: '游玩统计', launchers: '启动器', bottles: '容器',
      search_ph: '搜索游戏…', grid: '网格', list: '列表', immersive: '沉浸',
      auto: '自动', bridge: '桥接服务已连接', add: '添加',
      welcome_title: '让游戏各就其位',
      welcome_sub: 'Maltoria 帮助你运行 Windows 游戏，并整理属于自己的游戏库。',
      step1_t: '① 创建或导入容器', step1_d: '容器是游戏独立的 Windows 环境，运行时可稍后安装。',
      step2_t: '② 添加游戏，再选择启动程序', step2_d: '已有游戏不必重新下载；资料名称不会改变启动路径。',
      step3_t: '③ 选择资料来源', step3_d: '补充封面、简介与人物；不同平台的作品由你确认关联。',
      welcome_note: '接下来只保存偏好，不会扫描目录、下载运行时或发起刮削。',
      skip: '暂不刮削', choose_src: '选择资料来源',
      settings: '设置…', general: '通用',
      kill_t: '退出 Maltoria 时结束所有进程', kill_d: '退出应用时按此设置处理运行中的 Windows 程序。',
      appearance: '主题外观', dark: '深色', language: '界面语言', follow_sys: '跟随系统',
      terminal: '首选终端', bottle_loc: '默认容器位置', change: '更改…',
      lib_section: '游戏库', lib_ui: '游戏库界面', lib_ui_d: '选择适合你的浏览方式，也可从游戏库右上角快速切换。',
      grid_d: '紧凑排列，快速浏览全部封面', list_d: '按行查看游戏与游玩记录', imm_d: '大幅精选画面与分类游戏架',
      scan_title: '管理扫描文件夹', scan_folders: '扫描文件夹', add_folder: '添加文件夹',
      quick_scan: '递归扫描', done: '完成', add_folder_btn: '添加文件夹',
      games_in: '容器内游戏', view_all: '在游戏库查看全部',
      installed: '已安装的程序', installed_d: '浏览、固定或屏蔽容器内的可执行文件',
      btl_cfg: '容器配置', btl_cfg_d: '调整 Windows 版本、图形后端、超分与环境变量',
      procs: '运行中的进程', procs_d: '查看或结束当前容器内活跃的 Wine 进程',
      gcfg: '游戏配置', gcfg_d: '匹配本地 GameDB 社区兼容性与推荐设置',
      open_c: '打开 C: 盘', term: '终端', winetricks: 'Winetricks…', run: '运行…',
      auto_gfx: '自动选择图形后端 · Windows 11 · Wine',
      src_title: '选择资料来源',
      src_desc: '先选一个默认平台，需要时再单独调整。只影响新资料，不会重写已确认的作品。',
      default_src: '默认来源', follow_def: '跟随默认',
      name_info: '名称与基本信息', summary: '简介', cover: '封面', chars: '人物',
      char_note: '人物仅支持 Bangumi / VNDB / NextMoe。',
      allowed: '允许搜索的平台',
      search_note: '搜索会向所选平台发送作品名。平台名称不同也没关系，可分别搜索并确认条目。',
      cancel: '取消', save: '保存', collapse: '收起分类设置 −',
      game_data: '游戏资料', online: '在线匹配与关联', draft: '当前已关联（草稿）',
      unlink: '解除关联', search_plat: '搜索平台', cn_title: '作品的中文名称',
      link_id: '按 ID / 网址关联', search: '搜索',
      search_hint: '输入目标平台上的名称搜索，或粘贴作品 ID / 网址直接关联。',
      manual: '手动编辑与封面', edit_title: '手动编辑标题', edit_sum: '手动编辑简介',
      manual_hint: '手动内容优先于平台资料；关闭开关可恢复来源内容。',
      refresh_links: '刷新已保存的关联', save_data: '保存资料',
      game_tr: '游戏翻译', local: '本地', oauth: 'OAuth', api: 'API',
      providers: '服务列表', no_prov: '暂无已配置提供商', no_prov_h: '点击右上角「+ 添加」启动向导',
      choose_ai: '选择一种方式接入 AI 翻译', hover: '悬停卡片查看详情，点击直接进入配置',
      local_m: '本地模型', local_d: '离线运行 · 零费用', oauth_m: 'OAuth 账号', oauth_d: '浏览器授权 · 免密钥',
      api_m: 'API 密钥', api_d: '云端模型 · 自定义端点', start_cfg: '开始配置', unused: '当前版本未启用',
      wizard: '打开交互式配置向导', custom_api: '直接填写自定义 API',
      tab_wizard: '配置向导', tab_prov: '提供商', tab_global: '全局设置',
      capturing: '捕获中', prov_ctrl: '提供商与捕获控制', session: '当前活动会话',
      provider: '翻译提供商', arch: '目标架构', restore: '恢复历史',
      start_scan: '开始并扫描进程', refresh: '刷新进程', attach: '附加所选进程',
      detach: '分离', stop: '停止捕获', presets: '游戏翻译预设',
      enable_tr: '为此游戏启用翻译', auto_hud: '启动时弹出悬浮捕获窗', open_hud: '打开悬浮捕获窗',
      proc_list: '游戏进程清单', proc_hint: '选择完整身份记录（架构、PID 与启动时间）后再附加。',
      preview: '实时字幕预览', hooked: '捕获：已附加', tr_done: '翻译：done', idle: '通道空闲',
      speaker: '说话人：小春', original: '原文', translated: '译文',
      jp_line: '「桜が散る前に、もう一度ここで話そうって約束したよね」',
      zh_line: '“在樱花凋落之前，我们约定过还要在这里再聊一次的吧。”',
      win_ver: 'Windows 版本', build: '内部版本号', retina: 'Retina 模式', off: '关闭',
      sync: '增强同步', dpi: '屏幕分辨率 (DPI)', launcher: '启动器兼容性', input: '输入与控制器',
      gfx: '图形', setup: '设置模式', simple: '简单', backend: '图形后端', recommend: '自动推荐',
      dlss: 'DLSS→MetalFX 桥（仅 D3DMetal）', ctrl_panel: '控制面板', regedit: '注册表编辑器', winecfg: 'Wine 配置',
      run_set: '运行设置', program: '程序', locale: '语言区域', inherit: '继承容器',
      args: '启动参数', args_h: '启动参数，例如 -windowed', env_pre: '环境预设', preset: '预设',
      env_vars: '环境变量', var_n: '变量名', var_v: '变量值', add_env: '添加环境变量',
      overrides: '程序专属覆盖', shortcut: '创建快捷方式', reveal: '在访达中显示',
      search_comp: '搜索组件', search_c_ph: '搜索中…', available: '可用组件',
      install_sel: '安装选中组件', cjk: '中日韩字体',
      continue_playing: '继续游玩', launch: '启动', details: '详情', translation: '游戏翻译',
      ai_settings: 'AI 提供商设置…', add_plus: '+ 添加', session_now: '当前活动会话：demo001',
      linked_draft: '当前已关联（草稿）', search_platforms: '搜索平台', ymgal: '月幕',
      builtin: '内置 (llama.cpp)', id_link: '按 ID / 网址关联', default_is: '默认来源：Bangumi',
      src_line: 'Bangumi：中文作品资料 · VNDB：视觉小说 · Steam：商店资料 · 月幕 · NextMoe：Galgame 资料',
      ollama: 'Ollama', no_key: '无需密钥', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
      orig_title: '原标题', sidebar: '侧边栏', add_game: '添加作品', switch_view: '切换视图', toggle_theme: '切换浅色 / 深色',
      studio: '制作社', runtime: '运行环境', last_played: '上次游玩', playtime: '累计游玩',
      last7: '近 7 天', install_loc: '安装位置', close: '关闭', empty: '没有匹配的作品',
      single: '单列', dual: '双列', view_all_n: '在游戏库查看全部',
      cap_onboarding: '首次启动引导：先保存资料来源偏好，不扫描目录。',
      cap_settings: '通用设置：语言、主题、游戏库视图与桥接状态。',
      cap_scan: '扫描设置：选择入库目录、递归深度与过滤规则。',
      cap_bottle: '容器详情：封面、已安装程序、配置与运行入口。',
      cap_sources: '资料来源偏好：调整来源顺序与覆盖策略。',
      cap_metadata: '元数据编辑：手动修正标题、封面、简介与标签。',
      cap_translation: '实时翻译设置：选择提供商、模型与目标语言。',
      cap_capture: '捕获面板：确认进程、Hook 状态与字幕输出。',
      cap_configure: '容器配置：Wine、Windows 版本、Retina 与同步选项。',
      cap_run: '运行设置：图形后端、环境变量与启动参数。',
      cap_library: '网格布局：快捷键作用的主要界面区域。',
      cap_winetricks: 'Winetricks 面板：安装组件前先确认容器与日志。',
      cap_tr_entry: '凭证存储与 AI 翻译设置入口',
      cap_run_locale: '语言区域与单游戏运行覆盖',
      cap_wt_fonts: 'Winetricks 字体与运行库安装',
      cap_hook: 'LunaHook 线程角色与捕获状态',
      cap_bottle_maint: '容器页的运行进程与维护入口'
    },
    en: {
      library: 'Library', stats: 'Play Stats', launchers: 'Launchers', bottles: 'Bottles',
      search_ph: 'Search games…', grid: 'Grid', list: 'List', immersive: 'Immersive',
      auto: 'Auto', bridge: 'Bridge Service Connected', add: 'Add',
      welcome_title: 'Keep Every Game in Place',
      welcome_sub: 'Maltoria helps you run Windows games and organize your personal game library.',
      step1_t: '1. Create or Import a Bottle', step1_d: 'Bottles are isolated Windows environments; the runtime can be installed later.',
      step2_t: '2. Add Games and Choose Executables', step2_d: 'No need to re-download existing games; metadata titles never alter launch paths.',
      step3_t: '3. Choose Metadata Sources', step3_d: 'Enrich covers, summaries, and characters; you confirm matches across platforms.',
      welcome_note: 'This only saves your preferences — it won’t scan folders, download runtimes, or scrape automatically.',
      skip: 'Skip Scraping', choose_src: 'Choose Metadata Sources',
      settings: 'Settings…', general: 'General',
      kill_t: 'Terminate all processes when quitting Maltoria', kill_d: 'Applies this policy to running Windows programs on exit.',
      appearance: 'Appearance', dark: 'Dark', language: 'Interface Language', follow_sys: 'Follow System',
      terminal: 'Preferred Terminal', bottle_loc: 'Default Bottle Location', change: 'Change…',
      lib_section: 'Library', lib_ui: 'Library Layout', lib_ui_d: 'Pick how to browse your library, or switch quickly from the top-right toolbar.',
      grid_d: 'Compact grid to browse all covers quickly', list_d: 'Browse games and play history row by row', imm_d: 'Large featured artwork and categorized shelves',
      scan_title: 'Manage Scan Folders', scan_folders: 'Scan Folders', add_folder: 'Add Folder',
      quick_scan: 'Recursive scan', done: 'Done', add_folder_btn: 'Add Folder',
      games_in: 'Games in Bottle', view_all: 'View all in Library',
      installed: 'Installed Programs', installed_d: 'Browse, pin, or block executables inside this bottle',
      btl_cfg: 'Bottle Configuration', btl_cfg_d: 'Windows version, graphics backend, upscaling and environment',
      procs: 'Running Processes', procs_d: 'Inspect or terminate active Wine processes in this bottle',
      gcfg: 'Game Configs', gcfg_d: 'Match local GameDB compatibility presets and recommendations',
      open_c: 'Open C: Drive', term: 'Terminal', winetricks: 'Winetricks…', run: 'Run…',
      auto_gfx: 'Auto graphics backend · Windows 11 · Wine',
      src_title: 'Choose Metadata Sources',
      src_desc: 'Pick a default platform and optionally customize per field. Never overwrites confirmed entries.',
      default_src: 'Default Source', follow_def: 'Follow Default',
      name_info: 'Name & Basic Info', summary: 'Summary', cover: 'Cover', chars: 'Characters',
      char_note: 'Character scraping supports Bangumi, VNDB, and NextMoe.',
      allowed: 'Enabled Search Platforms',
      search_note: 'Searching sends the game title to selected platforms so you can confirm matching entries.',
      cancel: 'Cancel', save: 'Save', collapse: 'Hide Per-Field Overrides −',
      game_data: 'Game Metadata', online: 'Online Match & Linking', draft: 'Currently linked (draft)',
      unlink: 'Unlink', search_plat: 'Search platform', cn_title: 'Chinese title',
      link_id: 'Link by ID / URL', search: 'Search',
      search_hint: 'Search by name on the target platform, or paste an ID / URL to link directly.',
      manual: 'Manual Edit & Cover', edit_title: 'Manually edit title', edit_sum: 'Manually edit summary',
      manual_hint: 'Manual values override platform data; turning a switch off restores the source.',
      refresh_links: 'Refresh saved links', save_data: 'Save Metadata',
      game_tr: 'Game Translation', local: 'Local', oauth: 'OAuth', api: 'API',
      providers: 'Providers', no_prov: 'No providers configured', no_prov_h: 'Click “+ Add” to start the wizard',
      choose_ai: 'Choose how to connect AI translation', hover: 'Hover a card for details, click to configure',
      local_m: 'Local Model', local_d: 'Offline · no cost', oauth_m: 'OAuth Account', oauth_d: 'Browser sign-in · no key',
      api_m: 'API Key', api_d: 'Cloud models · custom endpoint', start_cfg: 'Start setup', unused: 'Not enabled in this build',
      wizard: 'Open interactive setup wizard', custom_api: 'Enter a custom API directly',
      tab_wizard: 'Setup Wizard', tab_prov: 'Providers', tab_global: 'Global Settings',
      capturing: 'Capturing', prov_ctrl: 'Provider & Capture Controls', session: 'Active session',
      provider: 'Translation provider', arch: 'Target architecture', restore: 'Restore history',
      start_scan: 'Start & Scan Processes', refresh: 'Refresh Processes', attach: 'Attach Selected',
      detach: 'Detach', stop: 'Stop Capture', presets: 'Game translation presets',
      enable_tr: 'Enable translation for this game', auto_hud: 'Show HUD on launch', open_hud: 'Open HUD',
      proc_list: 'Game Process List', proc_hint: 'Select the full identity (arch, PID, start time) before attaching.',
      preview: 'Live Subtitle Preview', hooked: 'Capture: attached', tr_done: 'Translation: done', idle: 'Channel idle',
      speaker: 'Speaker: Koharu', original: 'Original', translated: 'Translation',
      jp_line: '「桜が散る前に、もう一度ここで話そうって約束したよね」',
      zh_line: '“We promised to talk here once more before the cherry blossoms fell.”',
      win_ver: 'Windows Version', build: 'Build Number', retina: 'Retina Mode', off: 'Off',
      sync: 'Enhanced Sync', dpi: 'Screen DPI', launcher: 'Launcher Compatibility', input: 'Input & Controllers',
      gfx: 'Graphics', setup: 'Setup Mode', simple: 'Simple', backend: 'Graphics Backend', recommend: 'Auto Recommend',
      dlss: 'DLSS→MetalFX bridge (D3DMetal only)', ctrl_panel: 'Control Panel', regedit: 'Registry Editor', winecfg: 'Wine Config',
      run_set: 'Run Settings', program: 'Program', locale: 'Locale', inherit: 'Inherit Bottle',
      args: 'Launch Arguments', args_h: 'Launch arguments, e.g. -windowed', env_pre: 'Environment Preset', preset: 'Preset',
      env_vars: 'Environment Variables', var_n: 'Name', var_v: 'Value', add_env: 'Add variable',
      overrides: 'Per-program overrides', shortcut: 'Create Shortcut', reveal: 'Show in Finder',
      search_comp: 'Search components', search_c_ph: 'Searching…', available: 'Available components',
      install_sel: 'Install selected', cjk: 'CJK fonts',
      continue_playing: 'Continue Playing', launch: 'Launch', details: 'Details', translation: 'Translation',
      ai_settings: 'AI Provider Settings…', add_plus: '+ Add', session_now: 'Active session: demo001',
      linked_draft: 'Currently linked (draft)', search_platforms: 'Search platform', ymgal: 'YMGal',
      builtin: 'Built-in (llama.cpp)', id_link: 'Link by ID / URL', default_is: 'Default: Bangumi',
      src_line: 'Bangumi: Chinese titles · VNDB: visual novels · Steam: store data · YMGal · NextMoe',
      ollama: 'Ollama', no_key: 'No API Key', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
      orig_title: 'Original title', sidebar: 'Sidebar', add_game: 'Add title', switch_view: 'Switch view', toggle_theme: 'Toggle light / dark',
      studio: 'Studio', runtime: 'Runtime', last_played: 'Last played', playtime: 'Playtime',
      last7: 'Last 7 days', install_loc: 'Install location', close: 'Close', empty: 'No matching titles',
      single: 'Single', dual: 'Dual', view_all_n: 'View all in Library',
      cap_onboarding: 'First-launch onboarding: save source preferences without scanning yet.',
      cap_settings: 'General settings: language, theme, library layout and bridge status.',
      cap_scan: 'Scan settings: library folders, recursion depth and filters.',
      cap_bottle: 'Bottle detail: covers, installed programs, configuration and launch actions.',
      cap_sources: 'Source preferences: ordering and overwrite behavior.',
      cap_metadata: 'Metadata editor: manually correct title, cover, synopsis and tags.',
      cap_translation: 'Translation settings: provider, model and target language.',
      cap_capture: 'Capture panel: process, hook status and subtitle output.',
      cap_configure: 'Bottle configuration: Wine, Windows version, Retina and sync options.',
      cap_run: 'Run settings: graphics backend, environment variables and launch arguments.',
      cap_library: 'Grid layout: the main interface areas covered by shortcuts.',
      cap_winetricks: 'Winetricks panel: confirm the bottle and logs before installing components.',
      cap_tr_entry: 'Credential storage and AI translation settings',
      cap_run_locale: 'Locale and per-game runtime overrides',
      cap_wt_fonts: 'Winetricks font and runtime installation',
      cap_hook: 'LunaHook thread roles and capture status',
      cap_bottle_maint: 'Bottle maintenance and running-process entry'
    }
  };

  function fillLang(base) {
    const en = I18N.en;
    const out = Object.assign({}, en, base);
    return out;
  }

  I18N.ja = fillLang({
    library: 'ライブラリ', stats: 'プレイ統計', launchers: 'ランチャー', bottles: 'コンテナ',
    search_ph: 'ゲームを検索…', grid: 'グリッド', list: 'リスト', immersive: 'イマーシブ',
    auto: '自動', bridge: 'ブリッジ接続済み', add: '追加',
    welcome_title: 'ゲームを美しく整理しよう',
    welcome_sub: 'Maltoria は Windows ゲームを実行し、あなただけのゲームライブラリを整理します。',
    step1_t: '① コンテナを作成またはインポート', step1_d: 'コンテナはゲーム専用の独立した Windows 環境です。ランタイムは後から導入できます。',
    step2_t: '② ゲームを追加して起動プログラムを選択', step2_d: '既存ゲームを再ダウンロードする必要はありません。資料名は起動パスを変えません。',
    step3_t: '③ メタデータソースを選択', step3_d: 'カバー・あらすじ・キャラクターを補完します。紐付けはユーザーが確認します。',
    welcome_note: 'ここでは設定のみを保存し、スキャンや自動取得は実行しません。',
    skip: '今は取得しない', choose_src: 'メタデータソースを選択',
    settings: '設定…', general: '一般',
    kill_t: '終了時にすべてのプロセスを終了', kill_d: '終了時に実行中の Windows プログラムへこの方針を適用します。',
    appearance: '外観', dark: 'ダーク', language: '表示言語', follow_sys: 'システムに従う',
    terminal: '優先ターミナル', bottle_loc: '既定のコンテナ位置', change: '変更…',
    lib_section: 'ライブラリ', lib_ui: 'ライブラリ表示', lib_ui_d: '閲覧スタイルを選び、右上からも切り替えられます。',
    grid_d: 'すべてのカバーをコンパクトに表示', list_d: 'ゲームとプレイ記録を行単位で表示', imm_d: '大画面の注目作品とカテゴリー棚',
    scan_title: 'スキャンフォルダを管理', scan_folders: 'スキャンフォルダ', add_folder: 'フォルダを追加',
    quick_scan: '再帰スキャン', done: '完了', add_folder_btn: 'フォルダを追加',
    games_in: 'コンテナ内のゲーム', view_all: 'ライブラリですべて表示',
    installed: 'インストール済みプログラム', installed_d: '実行ファイルの閲覧、固定、ブロック',
    btl_cfg: 'コンテナ設定', btl_cfg_d: 'Windows バージョン、グラフィック、超解像、環境変数',
    procs: '実行中のプロセス', procs_d: 'このコンテナ内の Wine プロセスを確認・終了',
    gcfg: 'ゲーム設定', gcfg_d: 'GameDB の互換プリセットと推奨',
    open_c: 'C: を開く', term: 'ターミナル', winetricks: 'Winetricks…', run: '実行…',
    auto_gfx: 'グラフィックを自動選択 · Windows 11 · Wine',
    src_title: 'メタデータソースを選択',
    src_desc: 'まずデフォルトを選び、必要なら項目別に調整。確定済みの作品は上書きされません。',
    default_src: 'デフォルトソース', follow_def: 'デフォルトに従う',
    name_info: '名前と基本情報', summary: 'あらすじ', cover: 'カバー', chars: 'キャラクター',
    char_note: 'キャラクター取得は Bangumi / VNDB / NextMoe のみ対応。',
    allowed: '検索を許可するプラットフォーム',
    search_note: '検索は選択したプラットフォームへ作品名を送ります。名前が違っても個別に検索して確認できます。',
    cancel: 'キャンセル', save: '保存', collapse: '項目別設定を閉じる −',
    game_data: 'ゲーム情報', online: 'オンライン照合と紐付け', draft: '現在の紐付け（下書き）',
    unlink: '解除', search_plat: '検索プラットフォーム', cn_title: '作品の中国語名',
    link_id: 'ID / URL で紐付け', search: '検索',
    search_hint: '対象プラットフォームの名前で検索するか、ID / URL を貼り付けて直接紐付けます。',
    manual: '手動編集とカバー', edit_title: 'タイトルを手動編集', edit_sum: 'あらすじを手動編集',
    manual_hint: '手動入力はプラットフォーム資料より優先。スイッチを切ると元の内容に戻ります。',
    refresh_links: '保存済みの紐付けを更新', save_data: '資料を保存',
    game_tr: 'ゲーム翻訳', local: 'ローカル', oauth: 'OAuth', api: 'API',
    providers: 'サービス一覧', no_prov: '設定済みのプロバイダはありません', no_prov_h: '右上の「+ 追加」からウィザードを開始',
    choose_ai: 'AI 翻訳の接続方法を選ぶ', hover: 'カードにポインタを置くと詳細。クリックで設定へ',
    local_m: 'ローカルモデル', local_d: 'オフライン · 無料', oauth_m: 'OAuth アカウント', oauth_d: 'ブラウザ認証 · キー不要',
    api_m: 'API キー', api_d: 'クラウドモデル · カスタムエンドポイント', start_cfg: '設定を開始', unused: 'このビルドでは未使用',
    wizard: '対話型セットアップを開く', custom_api: 'カスタム API を直接入力',
    tab_wizard: 'セットアップ', tab_prov: 'プロバイダ', tab_global: '全体設定',
    capturing: 'キャプチャ中', prov_ctrl: 'プロバイダとキャプチャ', session: '現在のセッション',
    provider: '翻訳プロバイダ', arch: '対象アーキテクチャ', restore: '履歴を復元',
    start_scan: '開始してプロセスをスキャン', refresh: 'プロセスを更新', attach: '選択をアタッチ',
    detach: 'デタッチ', stop: 'キャプチャ停止', presets: 'ゲーム翻訳プリセット',
    enable_tr: 'このゲームで翻訳を有効化', auto_hud: '起動時に HUD を表示', open_hud: 'HUD を開く',
    proc_list: 'ゲームプロセス一覧', proc_hint: 'アーキテクチャ、PID、起動時刻を含む完全な記録を選んでからアタッチ。',
    preview: 'ライブ字幕プレビュー', hooked: 'キャプチャ：アタッチ済み', tr_done: '翻訳：done', idle: 'チャネル待機',
    speaker: '話者：小春', original: '原文', translated: '訳文',
    win_ver: 'Windows バージョン', build: 'ビルド番号', retina: 'Retina モード', off: 'オフ',
    sync: 'Enhanced Sync', dpi: '画面 DPI', launcher: 'ランチャー互換', input: '入力とコントローラ',
    gfx: 'グラフィック', setup: '設定モード', simple: 'シンプル', backend: 'グラフィックバックエンド', recommend: '自動推奨',
    dlss: 'DLSS→MetalFX ブリッジ（D3DMetal のみ）', ctrl_panel: 'コントロールパネル', regedit: 'レジストリエディタ', winecfg: 'Wine 設定',
    run_set: '実行設定', program: 'プログラム', locale: 'ロケール', inherit: 'コンテナを継承',
    args: '起動引数', args_h: '起動引数、例: -windowed', env_pre: '環境プリセット', preset: 'プリセット',
    env_vars: '環境変数', var_n: '名前', var_v: '値', add_env: '変数を追加',
    overrides: 'プログラム単位の上書き', shortcut: 'ショートカットを作成', reveal: 'Finder で表示',
    search_comp: 'コンポーネントを検索', search_c_ph: '検索中…', available: '利用可能なコンポーネント',
    install_sel: '選択をインストール', cjk: '中日韓フォント',
    continue_playing: '続きから', launch: '起動', details: '詳細', translation: '翻訳',
    ai_settings: 'AI プロバイダ設定…', add_plus: '+ 追加', session_now: '現在のセッション：demo001',
    linked_draft: '現在の紐付け（下書き）', search_platforms: '検索プラットフォーム', ymgal: '月幕',
    builtin: '内蔵 (llama.cpp)', id_link: 'ID / URL で紐付け', default_is: 'デフォルト：Bangumi',
    src_line: 'Bangumi：中国語資料 · VNDB：ビジュアルノベル · Steam：ストア · 月幕 · NextMoe',
    ollama: 'Ollama', no_key: 'キー不要', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
    orig_title: '原題', sidebar: 'サイドバー', add_game: '作品を追加', switch_view: '表示を切り替え', toggle_theme: 'ライト / ダーク切替',
    studio: 'スタジオ', runtime: '実行環境', last_played: '前回プレイ', playtime: '累計時間',
    last7: '直近 7 日', install_loc: 'インストール場所', close: '閉じる', empty: '一致する作品がありません',
    single: '1列', dual: '2列', view_all_n: 'ライブラリですべて表示',
    cap_onboarding: '初回起動：スキャンせず、まずソース設定だけ保存します。',
    cap_settings: '一般設定：言語、テーマ、ライブラリ表示、ブリッジ状態。',
    cap_scan: 'スキャン設定：フォルダ、再帰の深さ、フィルタ。',
    cap_bottle: 'コンテナ詳細：カバー、プログラム、設定と起動。',
    cap_sources: 'ソース設定：優先順位と上書き方針。',
    cap_metadata: 'メタデータ編集：タイトル、カバー、あらすじ、タグ。',
    cap_translation: '翻訳設定：プロバイダ、モデル、対象言語。',
    cap_capture: 'キャプチャ：プロセス、Hook、字幕出力。',
    cap_configure: 'コンテナ設定：Wine、Windows バージョン、Retina、同期。',
    cap_run: '実行設定：グラフィック、環境変数、起動引数。',
    cap_library: 'グリッド：ショートカットが効く主な領域。',
    cap_winetricks: 'Winetricks：導入前にコンテナとログを確認。',
    cap_tr_entry: '資格情報と AI 翻訳設定',
    cap_run_locale: 'ロケールとゲーム単位の上書き',
    cap_wt_fonts: 'Winetricks のフォントとランタイム',
    cap_hook: 'LunaHook のスレッド役割と状態',
    cap_bottle_maint: 'コンテナのプロセス管理とメンテ'
  });

  I18N.ko = fillLang({
    library: '라이브러리', stats: '플레이 통계', launchers: '런처', bottles: '컨테이너',
    search_ph: '게임 검색…', grid: '그리드', list: '목록', immersive: '몰입',
    auto: '자동', bridge: '브리지 연결됨', add: '추가',
    welcome_title: '게임을 제자리에',
    welcome_sub: 'Maltoria는 Windows 게임을 실행하고 당신만의 라이브러리를 정리합니다.',
    step1_t: '① 컨테이너 만들기 또는 가져오기', step1_d: '컨테이너는 독립 Windows 환경입니다. 런타임은 나중에 설치할 수 있습니다.',
    step2_t: '② 게임을 추가하고 실행 파일을 선택', step2_d: '이미 있는 게임을 다시 받을 필요는 없습니다. 자료 이름은 실행 경로를 바꾸지 않습니다.',
    step3_t: '③ 메타데이터 소스 선택', step3_d: '커버, 소개, 캐릭터를 보강합니다. 연결은 직접 확인합니다.',
    welcome_note: '지금은 설정만 저장하며 스캔·다운로드·스크래핑은 하지 않습니다.',
    skip: '지금은 건너뛰기', choose_src: '메타데이터 소스 선택',
    settings: '설정…', general: '일반',
    kill_t: '종료 시 모든 프로세스 종료', kill_d: '종료할 때 실행 중인 Windows 프로그램에 이 정책을 적용합니다.',
    appearance: '모양', dark: '다크', language: '인터페이스 언어', follow_sys: '시스템 따르기',
    terminal: '기본 터미널', bottle_loc: '기본 컨테이너 위치', change: '변경…',
    lib_section: '라이브러리', lib_ui: '라이브러리 레이아웃', lib_ui_d: '탐색 방식을 고르거나 오른쪽 위에서 바로 전환하세요.',
    grid_d: '커버를 촘촘히 빠르게 훑기', list_d: '게임과 플레이 기록을 행으로', imm_d: '큰 대표 아트와 분류 선반',
    scan_title: '스캔 폴더 관리', scan_folders: '스캔 폴더', add_folder: '폴더 추가',
    quick_scan: '재귀 스캔', done: '완료', add_folder_btn: '폴더 추가',
    games_in: '컨테이너 안 게임', view_all: '라이브러리에서 모두 보기',
    installed: '설치된 프로그램', installed_d: '실행 파일을 찾아 고정하거나 차단',
    btl_cfg: '컨테이너 구성', btl_cfg_d: 'Windows 버전, 그래픽, 업스케일, 환경 변수',
    procs: '실행 중인 프로세스', procs_d: '이 컨테이너의 Wine 프로세스를 확인하거나 종료',
    gcfg: '게임 설정', gcfg_d: 'GameDB 호환 프리셋과 권장값',
    open_c: 'C: 열기', term: '터미널', winetricks: 'Winetricks…', run: '실행…',
    auto_gfx: '그래픽 자동 선택 · Windows 11 · Wine',
    src_title: '메타데이터 소스 선택',
    src_desc: '기본 플랫폼을 고른 뒤 필드별로 조정할 수 있습니다. 확정된 작품은 덮어쓰지 않습니다.',
    default_src: '기본 소스', follow_def: '기본값 따르기',
    name_info: '이름과 기본 정보', summary: '소개', cover: '커버', chars: '캐릭터',
    char_note: '캐릭터 수집은 Bangumi / VNDB / NextMoe만 지원합니다.',
    allowed: '검색을 허용할 플랫폼',
    search_note: '검색은 선택한 플랫폼에 작품명을 보냅니다. 이름이 달라도 따로 검색해 확인할 수 있습니다.',
    cancel: '취소', save: '저장', collapse: '필드별 설정 닫기 −',
    game_data: '게임 자료', online: '온라인 매칭과 연결', draft: '현재 연결됨 (초안)',
    unlink: '연결 해제', search_plat: '검색 플랫폼', cn_title: '작품의 중국어 제목',
    link_id: 'ID / URL로 연결', search: '검색',
    search_hint: '대상 플랫폼에서 이름으로 검색하거나 ID / URL을 붙여 바로 연결하세요.',
    manual: '수동 편집과 커버', edit_title: '제목 수동 편집', edit_sum: '소개 수동 편집',
    manual_hint: '수동 값이 플랫폼 자료보다 우선합니다. 스위치를 끄면 원본이 복원됩니다.',
    refresh_links: '저장된 연결 새로고침', save_data: '자료 저장',
    game_tr: '게임 번역', local: '로컬', oauth: 'OAuth', api: 'API',
    providers: '제공자 목록', no_prov: '구성된 제공자가 없습니다', no_prov_h: '오른쪽 위 「+ 추가」로 마법사를 시작하세요',
    choose_ai: 'AI 번역 연결 방식 선택', hover: '카드에 올리면 상세, 클릭하면 설정',
    local_m: '로컬 모델', local_d: '오프라인 · 무료', oauth_m: 'OAuth 계정', oauth_d: '브라우저 인증 · 키 없음',
    api_m: 'API 키', api_d: '클라우드 모델 · 사용자 엔드포인트', start_cfg: '설정 시작', unused: '이 빌드에서 사용 안 함',
    wizard: '대화형 설정 마법사 열기', custom_api: '사용자 API 직접 입력',
    tab_wizard: '설정 마법사', tab_prov: '제공자', tab_global: '전역 설정',
    capturing: '캡처 중', prov_ctrl: '제공자와 캡처 제어', session: '활성 세션',
    provider: '번역 제공자', arch: '대상 아키텍처', restore: '기록 복원',
    start_scan: '시작 후 프로세스 스캔', refresh: '프로세스 새로고침', attach: '선택 항목 연결',
    detach: '분리', stop: '캡처 중지', presets: '게임 번역 프리셋',
    enable_tr: '이 게임에 번역 사용', auto_hud: '실행 시 HUD 표시', open_hud: 'HUD 열기',
    proc_list: '게임 프로세스 목록', proc_hint: '아키텍처, PID, 시작 시간이 포함된 전체 기록을 고른 뒤 연결하세요.',
    preview: '실시간 자막 미리보기', hooked: '캡처: 연결됨', tr_done: '번역: done', idle: '채널 대기',
    speaker: '화자: 코하루', original: '원문', translated: '번역',
    win_ver: 'Windows 버전', build: '빌드 번호', retina: 'Retina 모드', off: '끄기',
    sync: 'Enhanced Sync', dpi: '화면 DPI', launcher: '런처 호환', input: '입력과 컨트롤러',
    gfx: '그래픽', setup: '설정 모드', simple: '간단', backend: '그래픽 백엔드', recommend: '자동 추천',
    dlss: 'DLSS→MetalFX 브리지 (D3DMetal만)', ctrl_panel: '제어판', regedit: '레지스트리 편집기', winecfg: 'Wine 구성',
    run_set: '실행 설정', program: '프로그램', locale: '로케일', inherit: '컨테이너 상속',
    args: '실행 인자', args_h: '실행 인자, 예: -windowed', env_pre: '환경 프리셋', preset: '프리셋',
    env_vars: '환경 변수', var_n: '이름', var_v: '값', add_env: '변수 추가',
    overrides: '프로그램별 덮어쓰기', shortcut: '바로가기 만들기', reveal: 'Finder에서 보기',
    search_comp: '구성 요소 검색', search_c_ph: '검색 중…', available: '사용 가능한 구성 요소',
    install_sel: '선택 항목 설치', cjk: '한중일 글꼴',
    continue_playing: '이어서 플레이', launch: '실행', details: '상세', translation: '번역',
    ai_settings: 'AI 제공자 설정…', add_plus: '+ 추가', session_now: '활성 세션: demo001',
    linked_draft: '현재 연결됨 (초안)', search_platforms: '검색 플랫폼', ymgal: '월막',
    builtin: '내장 (llama.cpp)', id_link: 'ID / URL로 연결', default_is: '기본값: Bangumi',
    src_line: 'Bangumi: 중국어 자료 · VNDB: 비주얼 노벨 · Steam: 스토어 · 월막 · NextMoe',
    ollama: 'Ollama', no_key: '키 없음', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
    orig_title: '원제', sidebar: '사이드바', add_game: '작품 추가', switch_view: '보기 전환', toggle_theme: '라이트 / 다크 전환',
    studio: '스튜디오', runtime: '런타임', last_played: '마지막 플레이', playtime: '플레이 시간',
    last7: '최근 7일', install_loc: '설치 위치', close: '닫기', empty: '일치하는 작품 없음',
    single: '1열', dual: '2열', view_all_n: '라이브러리에서 모두 보기',
    cap_onboarding: '첫 실행: 스캔 없이 소스 설정만 저장합니다.',
    cap_settings: '일반 설정: 언어, 테마, 라이브러리 보기, 브리지 상태.',
    cap_scan: '스캔 설정: 폴더, 재귀 깊이, 필터.',
    cap_bottle: '컨테이너 상세: 커버, 프로그램, 설정과 실행.',
    cap_sources: '소스 설정: 우선순위와 덮어쓰기 정책.',
    cap_metadata: '메타데이터 편집: 제목, 커버, 소개, 태그.',
    cap_translation: '번역 설정: 제공자, 모델, 대상 언어.',
    cap_capture: '캡처 패널: 프로세스, 훅, 자막.',
    cap_configure: '컨테이너 구성: Wine, Windows 버전, Retina, 동기화.',
    cap_run: '실행 설정: 그래픽, 환경 변수, 인자.',
    cap_library: '그리드: 단축키가 동작하는 주요 영역.',
    cap_winetricks: 'Winetricks: 설치 전 컨테이너와 로그 확인.',
    cap_tr_entry: '자격 증명과 AI 번역 설정',
    cap_run_locale: '로케일과 게임별 덮어쓰기',
    cap_wt_fonts: 'Winetricks 글꼴과 런타임',
    cap_hook: 'LunaHook 스레드 역할과 상태',
    cap_bottle_maint: '컨테이너 프로세스와 유지보수'
  });

  I18N.fr = fillLang({
    library: 'Bibliothèque', stats: 'Statistiques', launchers: 'Lanceurs', bottles: 'Bottles',
    search_ph: 'Rechercher…', grid: 'Grille', list: 'Liste', immersive: 'Immersif',
    auto: 'Auto', bridge: 'Pont connecté', add: 'Ajouter',
    welcome_title: 'Chaque jeu à sa place',
    welcome_sub: 'Maltoria lance vos jeux Windows et organise votre bibliothèque.',
    step1_t: '1. Créer ou importer une Bottle', step1_d: 'Les Bottles sont des environnements Windows isolés ; le runtime peut être installé plus tard.',
    step2_t: '2. Ajouter des jeux et choisir les exécutables', step2_d: 'Pas besoin de retélécharger ; le titre des métadonnées ne change jamais le chemin de lancement.',
    step3_t: '3. Choisir les sources', step3_d: 'Complète jaquettes, résumés et personnages ; vous confirmez les correspondances.',
    welcome_note: 'Cela n’enregistre que vos préférences — aucun scan, téléchargement ou scraping automatique.',
    skip: 'Plus tard', choose_src: 'Choisir les sources',
    settings: 'Réglages…', general: 'Général',
    kill_t: 'Terminer tous les processus en quittant Maltoria', kill_d: 'Applique cette règle aux programmes Windows encore ouverts.',
    appearance: 'Apparence', dark: 'Sombre', language: 'Langue', follow_sys: 'Système',
    terminal: 'Terminal préféré', bottle_loc: 'Emplacement des Bottles', change: 'Modifier…',
    lib_section: 'Bibliothèque', lib_ui: 'Présentation', lib_ui_d: 'Choisissez comment parcourir, ou basculez depuis la barre en haut à droite.',
    grid_d: 'Grille compacte pour parcourir toutes les jaquettes', list_d: 'Jeux et historique ligne par ligne', imm_d: 'Grand visuel et étagères classées',
    scan_title: 'Gérer les dossiers à scanner', scan_folders: 'Dossiers', add_folder: 'Ajouter un dossier',
    quick_scan: 'Scan récursif', done: 'Terminé', add_folder_btn: 'Ajouter un dossier',
    games_in: 'Jeux dans la Bottle', view_all: 'Tout voir dans la bibliothèque',
    installed: 'Programmes installés', installed_d: 'Parcourir, épingler ou bloquer les exécutables',
    btl_cfg: 'Configuration Bottle', btl_cfg_d: 'Version Windows, graphique, upscaling et environnement',
    procs: 'Processus en cours', procs_d: 'Inspecter ou terminer les processus Wine de cette Bottle',
    gcfg: 'Réglages jeu', gcfg_d: 'Préréglages GameDB et recommandations',
    open_c: 'Ouvrir C:', term: 'Terminal', winetricks: 'Winetricks…', run: 'Exécuter…',
    auto_gfx: 'Backend graphique auto · Windows 11 · Wine',
    src_title: 'Choisir les sources',
    src_desc: 'Choisissez une plateforme par défaut, puis affinez par champ. Les fiches confirmées ne sont jamais écrasées.',
    default_src: 'Source par défaut', follow_def: 'Suivre le défaut',
    name_info: 'Nom et infos', summary: 'Résumé', cover: 'Jaquette', chars: 'Personnages',
    char_note: 'Les personnages ne sont disponibles que via Bangumi, VNDB et NextMoe.',
    allowed: 'Plateformes autorisées',
    search_note: 'La recherche envoie le titre aux plateformes choisies pour que vous confirmiez les fiches.',
    cancel: 'Annuler', save: 'Enregistrer', collapse: 'Masquer les overrides −',
    game_data: 'Fiche du jeu', online: 'Correspondance et liaisons', draft: 'Lié actuellement (brouillon)',
    unlink: 'Délier', search_plat: 'Plateforme de recherche', cn_title: 'Titre chinois',
    link_id: 'Lier par ID / URL', search: 'Rechercher',
    search_hint: 'Cherchez par nom, ou collez un ID / une URL pour lier directement.',
    manual: 'Édition manuelle et jaquette', edit_title: 'Modifier le titre', edit_sum: 'Modifier le résumé',
    manual_hint: 'Les valeurs manuelles priment ; désactiver le commutateur restaure la source.',
    refresh_links: 'Actualiser les liaisons', save_data: 'Enregistrer la fiche',
    game_tr: 'Traduction', local: 'Local', oauth: 'OAuth', api: 'API',
    providers: 'Fournisseurs', no_prov: 'Aucun fournisseur configuré', no_prov_h: 'Cliquez sur « + Ajouter » pour lancer l’assistant',
    choose_ai: 'Choisir comment connecter la traduction IA', hover: 'Survolez une carte, cliquez pour configurer',
    local_m: 'Modèle local', local_d: 'Hors ligne · gratuit', oauth_m: 'Compte OAuth', oauth_d: 'Auth navigateur · sans clé',
    api_m: 'Clé API', api_d: 'Modèles cloud · endpoint perso', start_cfg: 'Configurer', unused: 'Non activé dans cette version',
    wizard: 'Ouvrir l’assistant', custom_api: 'Saisir une API personnalisée',
    tab_wizard: 'Assistant', tab_prov: 'Fournisseurs', tab_global: 'Réglages globaux',
    capturing: 'Capture', prov_ctrl: 'Fournisseur et capture', session: 'Session active',
    provider: 'Fournisseur', arch: 'Architecture', restore: 'Restaurer l’historique',
    start_scan: 'Démarrer et scanner', refresh: 'Actualiser', attach: 'Attacher',
    detach: 'Détacher', stop: 'Arrêter', presets: 'Préréglages de traduction',
    enable_tr: 'Activer la traduction pour ce jeu', auto_hud: 'HUD au lancement', open_hud: 'Ouvrir le HUD',
    proc_list: 'Processus du jeu', proc_hint: 'Sélectionnez l’identité complète (arch, PID, heure) avant d’attacher.',
    preview: 'Aperçu des sous-titres', hooked: 'Capture : attachée', tr_done: 'Traduction : done', idle: 'Canal inactif',
    speaker: 'Locuteur : Koharu', original: 'Original', translated: 'Traduction',
    win_ver: 'Version Windows', build: 'Build', retina: 'Mode Retina', off: 'Désactivé',
    sync: 'Enhanced Sync', dpi: 'DPI écran', launcher: 'Compatibilité lanceur', input: 'Entrée et manettes',
    gfx: 'Graphismes', setup: 'Mode', simple: 'Simple', backend: 'Backend graphique', recommend: 'Auto',
    dlss: 'Pont DLSS→MetalFX (D3DMetal uniquement)', ctrl_panel: 'Panneau de configuration', regedit: 'Éditeur de registre', winecfg: 'Config Wine',
    run_set: 'Lancement', program: 'Programme', locale: 'Paramètres régionaux', inherit: 'Hériter de la Bottle',
    args: 'Arguments', args_h: 'Arguments, ex. -windowed', env_pre: 'Préréglage d’environnement', preset: 'Préréglage',
    env_vars: 'Variables d’environnement', var_n: 'Nom', var_v: 'Valeur', add_env: 'Ajouter une variable',
    overrides: 'Overrides par programme', shortcut: 'Créer un raccourci', reveal: 'Afficher dans le Finder',
    search_comp: 'Rechercher des composants', search_c_ph: 'Recherche…', available: 'Composants disponibles',
    install_sel: 'Installer la sélection', cjk: 'Polices CJK',
    continue_playing: 'Reprendre', launch: 'Lancer', details: 'Détails', translation: 'Traduction',
    ai_settings: 'Réglages IA…', add_plus: '+ Ajouter', session_now: 'Session active : demo001',
    linked_draft: 'Lié actuellement (brouillon)', search_platforms: 'Plateforme de recherche', ymgal: 'YMGal',
    builtin: 'Intégré (llama.cpp)', id_link: 'Lier par ID / URL', default_is: 'Défaut : Bangumi',
    src_line: 'Bangumi : titres chinois · VNDB : visual novels · Steam : boutique · YMGal · NextMoe',
    ollama: 'Ollama', no_key: 'Sans clé', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
    orig_title: 'Titre original', sidebar: 'Barre latérale', add_game: 'Ajouter un titre', switch_view: 'Changer de vue', toggle_theme: 'Clair / sombre',
    studio: 'Studio', runtime: 'Runtime', last_played: 'Dernière session', playtime: 'Temps de jeu',
    last7: '7 derniers jours', install_loc: 'Emplacement', close: 'Fermer', empty: 'Aucun titre',
    single: 'Simple', dual: 'Double', view_all_n: 'Tout voir dans la bibliothèque',
    cap_onboarding: 'Premier lancement : enregistrer les sources sans scanner.',
    cap_settings: 'Réglages généraux : langue, thème, vue et pont.',
    cap_scan: 'Scan : dossiers, profondeur, filtres.',
    cap_bottle: 'Bottle : jaquettes, programmes, configuration.',
    cap_sources: 'Sources : ordre et politique d’écrasement.',
    cap_metadata: 'Métadonnées : titre, jaquette, résumé, tags.',
    cap_translation: 'Traduction : fournisseur, modèle, langue.',
    cap_capture: 'Capture : processus, hook, sous-titres.',
    cap_configure: 'Config Bottle : Wine, Windows, Retina, sync.',
    cap_run: 'Lancement : graphique, variables, arguments.',
    cap_library: 'Grille : zones couvertes par les raccourcis.',
    cap_winetricks: 'Winetricks : vérifier Bottle et journaux.',
    cap_tr_entry: 'Identifiants et réglages de traduction',
    cap_run_locale: 'Paramètres régionaux et overrides',
    cap_wt_fonts: 'Polices et runtimes Winetricks',
    cap_hook: 'Rôles de threads LunaHook',
    cap_bottle_maint: 'Processus et maintenance de la Bottle'
  });

  I18N.es = fillLang({
    library: 'Biblioteca', stats: 'Estadísticas', launchers: 'Lanzadores', bottles: 'Bottles',
    search_ph: 'Buscar juegos…', grid: 'Cuadrícula', list: 'Lista', immersive: 'Inmersiva',
    auto: 'Auto', bridge: 'Puente conectado', add: 'Añadir',
    welcome_title: 'Cada juego en su sitio',
    welcome_sub: 'Maltoria ejecuta juegos de Windows y organiza tu biblioteca.',
    step1_t: '1. Crear o importar una Bottle', step1_d: 'Las Bottles son entornos Windows aislados; el runtime se puede instalar después.',
    step2_t: '2. Añadir juegos y elegir ejecutables', step2_d: 'No hace falta volver a descargar; el título de los metadatos no cambia la ruta de inicio.',
    step3_t: '3. Elegir fuentes', step3_d: 'Completa portadas, sinopsis y personajes; tú confirmas las coincidencias.',
    welcome_note: 'Solo guarda preferencias: no escanea, no descarga ni raspa automáticamente.',
    skip: 'Omitir', choose_src: 'Elegir fuentes',
    settings: 'Ajustes…', general: 'General',
    kill_t: 'Terminar todos los procesos al salir', kill_d: 'Aplica esta política a los programas de Windows abiertos.',
    appearance: 'Apariencia', dark: 'Oscuro', language: 'Idioma', follow_sys: 'Sistema',
    terminal: 'Terminal preferida', bottle_loc: 'Ubicación de Bottles', change: 'Cambiar…',
    lib_section: 'Biblioteca', lib_ui: 'Diseño', lib_ui_d: 'Elige cómo explorar o cambia desde la esquina superior derecha.',
    grid_d: 'Cuadrícula compacta para ver todas las portadas', list_d: 'Juegos e historial por filas', imm_d: 'Arte destacado y estantes',
    scan_title: 'Gestionar carpetas de escaneo', scan_folders: 'Carpetas', add_folder: 'Añadir carpeta',
    quick_scan: 'Escaneo recursivo', done: 'Listo', add_folder_btn: 'Añadir carpeta',
    games_in: 'Juegos en la Bottle', view_all: 'Ver todo en la biblioteca',
    installed: 'Programas instalados', installed_d: 'Explorar, fijar o bloquear ejecutables',
    btl_cfg: 'Configuración Bottle', btl_cfg_d: 'Versión de Windows, gráficos, upscaling y entorno',
    procs: 'Procesos en ejecución', procs_d: 'Inspeccionar o terminar procesos Wine de esta Bottle',
    gcfg: 'Ajustes del juego', gcfg_d: 'Ajustes de GameDB y recomendaciones',
    open_c: 'Abrir C:', term: 'Terminal', winetricks: 'Winetricks…', run: 'Ejecutar…',
    auto_gfx: 'Backend gráfico auto · Windows 11 · Wine',
    src_title: 'Elegir fuentes',
    src_desc: 'Elige una plataforma por defecto y afina por campo. Las fichas confirmadas no se sobrescriben.',
    default_src: 'Fuente predeterminada', follow_def: 'Seguir el valor predeterminado',
    name_info: 'Nombre e información', summary: 'Sinopsis', cover: 'Portada', chars: 'Personajes',
    char_note: 'Los personajes solo están en Bangumi, VNDB y NextMoe.',
    allowed: 'Plataformas permitidas',
    search_note: 'La búsqueda envía el título a las plataformas elegidas para que confirmes las fichas.',
    cancel: 'Cancelar', save: 'Guardar', collapse: 'Ocultar overrides −',
    game_data: 'Ficha del juego', online: 'Coincidencia y enlaces', draft: 'Enlazado ahora (borrador)',
    unlink: 'Desenlazar', search_plat: 'Plataforma de búsqueda', cn_title: 'Título chino',
    link_id: 'Enlazar por ID / URL', search: 'Buscar',
    search_hint: 'Busca por nombre o pega un ID / URL para enlazar directamente.',
    manual: 'Edición manual y portada', edit_title: 'Editar título', edit_sum: 'Editar sinopsis',
    manual_hint: 'Los valores manuales tienen prioridad; apagar el interruptor restaura la fuente.',
    refresh_links: 'Actualizar enlaces', save_data: 'Guardar ficha',
    game_tr: 'Traducción', local: 'Local', oauth: 'OAuth', api: 'API',
    providers: 'Proveedores', no_prov: 'No hay proveedores', no_prov_h: 'Pulsa «+ Añadir» para abrir el asistente',
    choose_ai: 'Elige cómo conectar la traducción IA', hover: 'Pasa el cursor; haz clic para configurar',
    local_m: 'Modelo local', local_d: 'Sin conexión · gratis', oauth_m: 'Cuenta OAuth', oauth_d: 'Inicio en el navegador · sin clave',
    api_m: 'Clave API', api_d: 'Modelos en la nube · endpoint propio', start_cfg: 'Configurar', unused: 'No activado en esta versión',
    wizard: 'Abrir el asistente', custom_api: 'Introducir una API personalizada',
    tab_wizard: 'Asistente', tab_prov: 'Proveedores', tab_global: 'Ajustes globales',
    capturing: 'Capturando', prov_ctrl: 'Proveedor y captura', session: 'Sesión activa',
    provider: 'Proveedor', arch: 'Arquitectura', restore: 'Restaurar historial',
    start_scan: 'Iniciar y escanear', refresh: 'Actualizar', attach: 'Adjuntar',
    detach: 'Separar', stop: 'Detener', presets: 'Ajustes de traducción',
    enable_tr: 'Activar traducción para este juego', auto_hud: 'HUD al iniciar', open_hud: 'Abrir HUD',
    proc_list: 'Procesos del juego', proc_hint: 'Elige la identidad completa (arch, PID, hora) antes de adjuntar.',
    preview: 'Vista previa de subtítulos', hooked: 'Captura: adjuntada', tr_done: 'Traducción: done', idle: 'Canal inactivo',
    speaker: 'Hablante: Koharu', original: 'Original', translated: 'Traducción',
    win_ver: 'Versión de Windows', build: 'Compilación', retina: 'Modo Retina', off: 'Desactivado',
    sync: 'Enhanced Sync', dpi: 'DPI de pantalla', launcher: 'Compatibilidad del lanzador', input: 'Entrada y mandos',
    gfx: 'Gráficos', setup: 'Modo', simple: 'Simple', backend: 'Backend gráfico', recommend: 'Auto',
    dlss: 'Puente DLSS→MetalFX (solo D3DMetal)', ctrl_panel: 'Panel de control', regedit: 'Editor del registro', winecfg: 'Config. Wine',
    run_set: 'Ejecución', program: 'Programa', locale: 'Configuración regional', inherit: 'Heredar Bottle',
    args: 'Argumentos', args_h: 'Argumentos, p. ej. -windowed', env_pre: 'Ajuste de entorno', preset: 'Ajuste',
    env_vars: 'Variables de entorno', var_n: 'Nombre', var_v: 'Valor', add_env: 'Añadir variable',
    overrides: 'Overrides por programa', shortcut: 'Crear acceso directo', reveal: 'Mostrar en el Finder',
    search_comp: 'Buscar componentes', search_c_ph: 'Buscando…', available: 'Componentes disponibles',
    install_sel: 'Instalar selección', cjk: 'Fuentes CJK',
    continue_playing: 'Seguir jugando', launch: 'Iniciar', details: 'Detalles', translation: 'Traducción',
    ai_settings: 'Ajustes de IA…', add_plus: '+ Añadir', session_now: 'Sesión activa: demo001',
    linked_draft: 'Enlazado ahora (borrador)', search_platforms: 'Plataforma de búsqueda', ymgal: 'YMGal',
    builtin: 'Integrado (llama.cpp)', id_link: 'Enlazar por ID / URL', default_is: 'Predeterminado: Bangumi',
    src_line: 'Bangumi: títulos chinos · VNDB: novelas visuales · Steam: tienda · YMGal · NextMoe',
    ollama: 'Ollama', no_key: 'Sin clave', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
    orig_title: 'Título original', sidebar: 'Barra lateral', add_game: 'Añadir título', switch_view: 'Cambiar vista', toggle_theme: 'Claro / oscuro',
    studio: 'Estudio', runtime: 'Runtime', last_played: 'Última partida', playtime: 'Tiempo de juego',
    last7: 'Últimos 7 días', install_loc: 'Ubicación', close: 'Cerrar', empty: 'Sin coincidencias',
    single: 'Simple', dual: 'Doble', view_all_n: 'Ver todo en la biblioteca',
    cap_onboarding: 'Primer inicio: guardar fuentes sin escanear.',
    cap_settings: 'Ajustes: idioma, tema, vista y puente.',
    cap_scan: 'Escaneo: carpetas, profundidad y filtros.',
    cap_bottle: 'Bottle: portadas, programas y configuración.',
    cap_sources: 'Fuentes: orden y sobrescritura.',
    cap_metadata: 'Metadatos: título, portada, sinopsis, etiquetas.',
    cap_translation: 'Traducción: proveedor, modelo e idioma.',
    cap_capture: 'Captura: proceso, hook y subtítulos.',
    cap_configure: 'Config. Bottle: Wine, Windows, Retina, sync.',
    cap_run: 'Ejecución: gráficos, variables y argumentos.',
    cap_library: 'Cuadrícula: zonas cubiertas por atajos.',
    cap_winetricks: 'Winetricks: confirma Bottle y registros.',
    cap_tr_entry: 'Credenciales y ajustes de traducción',
    cap_run_locale: 'Configuración regional y overrides',
    cap_wt_fonts: 'Fuentes y runtimes de Winetricks',
    cap_hook: 'Roles de hilos de LunaHook',
    cap_bottle_maint: 'Procesos y mantenimiento de la Bottle'
  });

  I18N.it = fillLang({
    library: 'Libreria', stats: 'Statistiche', launchers: 'Launcher', bottles: 'Bottle',
    search_ph: 'Cerca giochi…', grid: 'Griglia', list: 'Elenco', immersive: 'Immersiva',
    auto: 'Auto', bridge: 'Bridge connesso', add: 'Aggiungi',
    welcome_title: 'Ogni gioco al suo posto',
    welcome_sub: 'Maltoria esegue i giochi Windows e organizza la libreria.',
    step1_t: '1. Crea o importa una Bottle', step1_d: 'Le Bottle sono ambienti Windows isolati; il runtime si può installare dopo.',
    step2_t: '2. Aggiungi giochi e scegli gli eseguibili', step2_d: 'Non serve scaricare di nuovo; il titolo dei metadati non cambia il percorso di avvio.',
    step3_t: '3. Scegli le fonti', step3_d: 'Completa copertine, sinossi e personaggi; confermi tu le corrispondenze.',
    welcome_note: 'Salva solo le preferenze: non scansiona, non scarica e non estrae in automatico.',
    skip: 'Salta', choose_src: 'Scegli le fonti',
    settings: 'Impostazioni…', general: 'Generale',
    kill_t: 'Termina tutti i processi all’uscita', kill_d: 'Applica questa regola ai programmi Windows aperti.',
    appearance: 'Aspetto', dark: 'Scuro', language: 'Lingua', follow_sys: 'Sistema',
    terminal: 'Terminale preferito', bottle_loc: 'Posizione delle Bottle', change: 'Cambia…',
    lib_section: 'Libreria', lib_ui: 'Layout', lib_ui_d: 'Scegli come esplorare o cambia dall’angolo in alto a destra.',
    grid_d: 'Griglia compatta per vedere tutte le copertine', list_d: 'Giochi e cronologia in righe', imm_d: 'Artwork in evidenza e scaffali',
    scan_title: 'Gestisci le cartelle di scansione', scan_folders: 'Cartelle', add_folder: 'Aggiungi cartella',
    quick_scan: 'Scansione ricorsiva', done: 'Fatto', add_folder_btn: 'Aggiungi cartella',
    games_in: 'Giochi nella Bottle', view_all: 'Vedi tutto in libreria',
    installed: 'Programmi installati', installed_d: 'Sfoglia, fissa o blocca gli eseguibili',
    btl_cfg: 'Configurazione Bottle', btl_cfg_d: 'Versione Windows, grafica, upscaling e ambiente',
    procs: 'Processi in esecuzione', procs_d: 'Ispeziona o termina i processi Wine di questa Bottle',
    gcfg: 'Impostazioni del gioco', gcfg_d: 'Impostazioni GameDB e consigli',
    open_c: 'Apri C:', term: 'Terminale', winetricks: 'Winetricks…', run: 'Esegui…',
    auto_gfx: 'Backend grafico auto · Windows 11 · Wine',
    src_title: 'Scegli le fonti',
    src_desc: 'Scegli una piattaforma predefinita e perfeziona per campo. Le schede confermate non vengono sovrascritte.',
    default_src: 'Fonte predefinita', follow_def: 'Segui il valore predefinito',
    name_info: 'Nome e informazioni', summary: 'Sinossi', cover: 'Copertina', chars: 'Personaggi',
    char_note: 'I personaggi sono disponibili solo su Bangumi, VNDB e NextMoe.',
    allowed: 'Piattaforme consentite',
    search_note: 'La ricerca invia il titolo alle piattaforme scelte così puoi confermare le schede.',
    cancel: 'Annulla', save: 'Salva', collapse: 'Nascondi override −',
    game_data: 'Scheda del gioco', online: 'Corrispondenza e collegamenti', draft: 'Collegato ora (bozza)',
    unlink: 'Scollega', search_plat: 'Piattaforma di ricerca', cn_title: 'Titolo cinese',
    link_id: 'Collega per ID / URL', search: 'Cerca',
    search_hint: 'Cerca per nome o incolla un ID / URL per collegare direttamente.',
    manual: 'Modifica manuale e copertina', edit_title: 'Modifica titolo', edit_sum: 'Modifica sinossi',
    manual_hint: 'I valori manuali hanno priorità; spegnere l’interruttore ripristina la fonte.',
    refresh_links: 'Aggiorna collegamenti', save_data: 'Salva scheda',
    game_tr: 'Traduzione', local: 'Locale', oauth: 'OAuth', api: 'API',
    providers: 'Provider', no_prov: 'Nessun provider', no_prov_h: 'Premi «+ Aggiungi» per aprire la procedura guidata',
    choose_ai: 'Scegli come collegare la traduzione IA', hover: 'Passa il mouse; fai clic per configurare',
    local_m: 'Modello locale', local_d: 'Offline · gratuito', oauth_m: 'Account OAuth', oauth_d: 'Accesso nel browser · nessuna chiave',
    api_m: 'Chiave API', api_d: 'Modelli cloud · endpoint personalizzato', start_cfg: 'Configura', unused: 'Non attivato in questa versione',
    wizard: 'Apri la procedura guidata', custom_api: 'Inserisci un’API personalizzata',
    tab_wizard: 'Procedura guidata', tab_prov: 'Provider', tab_global: 'Impostazioni globali',
    capturing: 'Cattura in corso', prov_ctrl: 'Provider e cattura', session: 'Sessione attiva',
    provider: 'Provider', arch: 'Architettura', restore: 'Ripristina cronologia',
    start_scan: 'Avvia e scansiona', refresh: 'Aggiorna', attach: 'Collega',
    detach: 'Scollega', stop: 'Ferma', presets: 'Impostazioni di traduzione',
    enable_tr: 'Attiva la traduzione per questo gioco', auto_hud: 'HUD all’avvio', open_hud: 'Apri HUD',
    proc_list: 'Processi del gioco', proc_hint: 'Scegli l’identità completa (arch, PID, ora) prima di collegare.',
    preview: 'Anteprima sottotitoli', hooked: 'Cattura: collegata', tr_done: 'Traduzione: done', idle: 'Canale inattivo',
    speaker: 'Parlante: Koharu', original: 'Originale', translated: 'Traduzione',
    win_ver: 'Versione di Windows', build: 'Build', retina: 'Modalità Retina', off: 'Disattivato',
    sync: 'Enhanced Sync', dpi: 'DPI dello schermo', launcher: 'Compatibilità launcher', input: 'Input e controller',
    gfx: 'Grafica', setup: 'Modalità', simple: 'Semplice', backend: 'Backend grafico', recommend: 'Auto',
    dlss: 'Ponte DLSS→MetalFX (solo D3DMetal)', ctrl_panel: 'Pannello di controllo', regedit: 'Editor del Registro', winecfg: 'Config. Wine',
    run_set: 'Esecuzione', program: 'Programma', locale: 'Impostazioni locali', inherit: 'Eredita Bottle',
    args: 'Argomenti', args_h: 'Argomenti, es. -windowed', env_pre: 'Preimpostazione ambiente', preset: 'Preimpostazione',
    env_vars: 'Variabili d’ambiente', var_n: 'Nome', var_v: 'Valore', add_env: 'Aggiungi variabile',
    overrides: 'Override per programma', shortcut: 'Crea collegamento', reveal: 'Mostra nel Finder',
    search_comp: 'Cerca componenti', search_c_ph: 'Cercando…', available: 'Componenti disponibili',
    install_sel: 'Installa selezione', cjk: 'Font CJK',
    continue_playing: 'Continua', launch: 'Avvia', details: 'Dettagli', translation: 'Traduzione',
    ai_settings: 'Impostazioni IA…', add_plus: '+ Aggiungi', session_now: 'Sessione attiva: demo001',
    linked_draft: 'Collegato ora (bozza)', search_platforms: 'Piattaforma di ricerca', ymgal: 'YMGal',
    builtin: 'Integrato (llama.cpp)', id_link: 'Collega per ID / URL', default_is: 'Predefinito: Bangumi',
    src_line: 'Bangumi: titoli cinesi · VNDB: visual novel · Steam: store · YMGal · NextMoe',
    ollama: 'Ollama', no_key: 'Nessuna chiave', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
    orig_title: 'Titolo originale', sidebar: 'Barra laterale', add_game: 'Aggiungi titolo', switch_view: 'Cambia vista', toggle_theme: 'Chiaro / scuro',
    studio: 'Studio', runtime: 'Runtime', last_played: 'Ultima sessione', playtime: 'Tempo di gioco',
    last7: 'Ultimi 7 giorni', install_loc: 'Posizione', close: 'Chiudi', empty: 'Nessuna corrispondenza',
    single: 'Singola', dual: 'Doppia', view_all_n: 'Vedi tutto in libreria',
    cap_onboarding: 'Primo avvio: salva le fonti senza scansionare.',
    cap_settings: 'Impostazioni: lingua, tema, vista e bridge.',
    cap_scan: 'Scansione: cartelle, profondità, filtri.',
    cap_bottle: 'Bottle: copertine, programmi, configurazione.',
    cap_sources: 'Fonti: ordine e sovrascrittura.',
    cap_metadata: 'Metadati: titolo, copertina, sinossi, tag.',
    cap_translation: 'Traduzione: provider, modello, lingua.',
    cap_capture: 'Cattura: processo, hook, sottotitoli.',
    cap_configure: 'Config Bottle: Wine, Windows, Retina, sync.',
    cap_run: 'Avvio: grafica, variabili, argomenti.',
    cap_library: 'Griglia: aree coperte dalle scorciatoie.',
    cap_winetricks: 'Winetricks: controlla Bottle e log.',
    cap_tr_entry: 'Credenziali e impostazioni traduzione',
    cap_run_locale: 'Lingua e override per gioco',
    cap_wt_fonts: 'Font e runtime Winetricks',
    cap_hook: 'Ruoli thread LunaHook',
    cap_bottle_maint: 'Processi e manutenzione della Bottle'
  });

  I18N.de = fillLang({
    library: 'Bibliothek', stats: 'Spielzeit', launchers: 'Launcher', bottles: 'Bottles',
    search_ph: 'Spiele suchen…', grid: 'Raster', list: 'Liste', immersive: 'Immersiv',
    auto: 'Auto', bridge: 'Bridge verbunden', add: 'Hinzufügen',
    welcome_title: 'Jedes Spiel an seinem Platz',
    welcome_sub: 'Maltoria startet Windows-Spiele und ordnet deine Bibliothek.',
    step1_t: '1. Bottle erstellen oder importieren', step1_d: 'Bottles sind isolierte Windows-Umgebungen; die Laufzeit kann später installiert werden.',
    step2_t: '2. Spiele hinzufügen und ausführbare Dateien wählen', step2_d: 'Kein erneutes Herunterladen nötig; Metadaten-Titel ändern den Startpfad nicht.',
    step3_t: '3. Quellen wählen', step3_d: 'Cover, Kurztexte und Figuren ergänzen; Treffer bestätigst du selbst.',
    welcome_note: 'Speichert nur Einstellungen — kein Scan, Download oder automatisches Scraping.',
    skip: 'Überspringen', choose_src: 'Quellen wählen',
    settings: 'Einstellungen…', general: 'Allgemein',
    kill_t: 'Beim Beenden alle Prozesse beenden', kill_d: 'Wendet diese Regel auf laufende Windows-Programme an.',
    appearance: 'Erscheinungsbild', dark: 'Dunkel', language: 'Sprache', follow_sys: 'System',
    terminal: 'Bevorzugtes Terminal', bottle_loc: 'Bottle-Speicherort', change: 'Ändern…',
    lib_section: 'Bibliothek', lib_ui: 'Layout', lib_ui_d: 'Wähle die Ansicht oder wechsle oben rechts.',
    grid_d: 'Kompaktes Raster für alle Cover', list_d: 'Spiele und Verlauf zeilenweise', imm_d: 'Großes Artwork und Regale',
    scan_title: 'Scan-Ordner verwalten', scan_folders: 'Ordner', add_folder: 'Ordner hinzufügen',
    quick_scan: 'Rekursiver Scan', done: 'Fertig', add_folder_btn: 'Ordner hinzufügen',
    games_in: 'Spiele in der Bottle', view_all: 'Alles in der Bibliothek',
    installed: 'Installierte Programme', installed_d: 'Ausführbare Dateien durchsuchen, anheften oder sperren',
    btl_cfg: 'Bottle-Konfiguration', btl_cfg_d: 'Windows-Version, Grafik, Upscaling und Umgebung',
    procs: 'Laufende Prozesse', procs_d: 'Wine-Prozesse dieser Bottle prüfen oder beenden',
    gcfg: 'Spiel-Einstellungen', gcfg_d: 'GameDB-Vorgaben und Empfehlungen',
    open_c: 'C: öffnen', term: 'Terminal', winetricks: 'Winetricks…', run: 'Ausführen…',
    auto_gfx: 'Grafik-Backend auto · Windows 11 · Wine',
    src_title: 'Quellen wählen',
    src_desc: 'Wähle eine Standardplattform und passe Felder an. Bestätigte Einträge werden nicht überschrieben.',
    default_src: 'Standardquelle', follow_def: 'Standard folgen',
    name_info: 'Name und Infos', summary: 'Kurztext', cover: 'Cover', chars: 'Figuren',
    char_note: 'Figuren gibt es nur bei Bangumi, VNDB und NextMoe.',
    allowed: 'Erlaubte Plattformen',
    search_note: 'Die Suche sendet den Titel an die gewählten Plattformen, damit du Einträge bestätigen kannst.',
    cancel: 'Abbrechen', save: 'Speichern', collapse: 'Overrides ausblenden −',
    game_data: 'Spieldaten', online: 'Abgleich und Verknüpfung', draft: 'Derzeit verknüpft (Entwurf)',
    unlink: 'Trennen', search_plat: 'Suchplattform', cn_title: 'Chinesischer Titel',
    link_id: 'Per ID / URL verknüpfen', search: 'Suchen',
    search_hint: 'Nach Namen suchen oder ID / URL einfügen, um direkt zu verknüpfen.',
    manual: 'Manuelle Bearbeitung und Cover', edit_title: 'Titel bearbeiten', edit_sum: 'Kurztext bearbeiten',
    manual_hint: 'Manuelle Werte haben Vorrang; Ausschalten stellt die Quelle wieder her.',
    refresh_links: 'Verknüpfungen aktualisieren', save_data: 'Daten speichern',
    game_tr: 'Übersetzung', local: 'Lokal', oauth: 'OAuth', api: 'API',
    providers: 'Anbieter', no_prov: 'Keine Anbieter', no_prov_h: 'Klicke auf „+ Hinzufügen“, um den Assistenten zu öffnen',
    choose_ai: 'Verbindung für KI-Übersetzung wählen', hover: 'Karte überfahren, klicken zum Einrichten',
    local_m: 'Lokales Modell', local_d: 'Offline · kostenlos', oauth_m: 'OAuth-Konto', oauth_d: 'Anmeldung im Browser · kein Schlüssel',
    api_m: 'API-Schlüssel', api_d: 'Cloud-Modelle · eigener Endpunkt', start_cfg: 'Einrichten', unused: 'In dieser Version nicht aktiv',
    wizard: 'Assistent öffnen', custom_api: 'Eigene API eingeben',
    tab_wizard: 'Assistent', tab_prov: 'Anbieter', tab_global: 'Globale Einstellungen',
    capturing: 'Aufnahme', prov_ctrl: 'Anbieter und Capture', session: 'Aktive Sitzung',
    provider: 'Anbieter', arch: 'Architektur', restore: 'Verlauf wiederherstellen',
    start_scan: 'Starten und scannen', refresh: 'Aktualisieren', attach: 'Anhängen',
    detach: 'Lösen', stop: 'Stoppen', presets: 'Übersetzungs-Vorgaben',
    enable_tr: 'Übersetzung für dieses Spiel aktivieren', auto_hud: 'HUD beim Start', open_hud: 'HUD öffnen',
    proc_list: 'Spielprozesse', proc_hint: 'Wähle die vollständige Identität (Arch, PID, Zeit) vor dem Anhängen.',
    preview: 'Untertitel-Vorschau', hooked: 'Capture: angehängt', tr_done: 'Übersetzung: done', idle: 'Kanal inaktiv',
    speaker: 'Sprecherin: Koharu', original: 'Original', translated: 'Übersetzung',
    win_ver: 'Windows-Version', build: 'Build', retina: 'Retina-Modus', off: 'Aus',
    sync: 'Enhanced Sync', dpi: 'Bildschirm-DPI', launcher: 'Launcher-Kompatibilität', input: 'Eingabe und Controller',
    gfx: 'Grafik', setup: 'Modus', simple: 'Einfach', backend: 'Grafik-Backend', recommend: 'Auto',
    dlss: 'DLSS→MetalFX-Brücke (nur D3DMetal)', ctrl_panel: 'Systemsteuerung', regedit: 'Registrierungs-Editor', winecfg: 'Wine-Config',
    run_set: 'Start', program: 'Programm', locale: 'Gebietsschema', inherit: 'Bottle erben',
    args: 'Argumente', args_h: 'Argumente, z. B. -windowed', env_pre: 'Umgebungsvorgabe', preset: 'Vorgabe',
    env_vars: 'Umgebungsvariablen', var_n: 'Name', var_v: 'Wert', add_env: 'Variable hinzufügen',
    overrides: 'Overrides pro Programm', shortcut: 'Verknüpfung erstellen', reveal: 'Im Finder zeigen',
    search_comp: 'Komponenten suchen', search_c_ph: 'Suche…', available: 'Verfügbare Komponenten',
    install_sel: 'Auswahl installieren', cjk: 'CJK-Schriften',
    continue_playing: 'Weiterspielen', launch: 'Starten', details: 'Details', translation: 'Übersetzung',
    ai_settings: 'KI-Einstellungen…', add_plus: '+ Hinzufügen', session_now: 'Aktive Sitzung: demo001',
    linked_draft: 'Derzeit verknüpft (Entwurf)', search_platforms: 'Suchplattform', ymgal: 'YMGal',
    builtin: 'Integriert (llama.cpp)', id_link: 'Per ID / URL verknüpfen', default_is: 'Standard: Bangumi',
    src_line: 'Bangumi: chinesische Titel · VNDB: Visual Novels · Steam: Store · YMGal · NextMoe',
    ollama: 'Ollama', no_key: 'Kein Schlüssel', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
    orig_title: 'Originaltitel', sidebar: 'Seitenleiste', add_game: 'Titel hinzufügen', switch_view: 'Ansicht wechseln', toggle_theme: 'Hell / dunkel',
    studio: 'Studio', runtime: 'Laufzeit', last_played: 'Zuletzt gespielt', playtime: 'Spielzeit',
    last7: 'Letzte 7 Tage', install_loc: 'Speicherort', close: 'Schließen', empty: 'Keine Treffer',
    single: 'Einzeln', dual: 'Doppelt', view_all_n: 'Alles in der Bibliothek',
    cap_onboarding: 'Erster Start: Quellen speichern, ohne zu scannen.',
    cap_settings: 'Allgemein: Sprache, Thema, Ansicht, Bridge.',
    cap_scan: 'Scan: Ordner, Tiefe, Filter.',
    cap_bottle: 'Bottle: Cover, Programme, Konfiguration.',
    cap_sources: 'Quellen: Reihenfolge und Überschreiben.',
    cap_metadata: 'Metadaten: Titel, Cover, Text, Tags.',
    cap_translation: 'Übersetzung: Anbieter, Modell, Sprache.',
    cap_capture: 'Capture: Prozess, Hook, Untertitel.',
    cap_configure: 'Bottle-Config: Wine, Windows, Retina, Sync.',
    cap_run: 'Start: Grafik, Variablen, Argumente.',
    cap_library: 'Raster: Bereiche der Tastenkürzel.',
    cap_winetricks: 'Winetricks: Bottle und Logs prüfen.',
    cap_tr_entry: 'Anmeldedaten und Übersetzungs-Einstellungen',
    cap_run_locale: 'Gebietsschema und Spiel-Overrides',
    cap_wt_fonts: 'Winetricks-Schriften und Runtimes',
    cap_hook: 'LunaHook-Thread-Rollen',
    cap_bottle_maint: 'Prozesse und Wartung der Bottle'
  });

  I18N.ru = fillLang({
    library: 'Библиотека', stats: 'Статистика', launchers: 'Лаунчеры', bottles: 'Bottle',
    search_ph: 'Поиск игр…', grid: 'Сетка', list: 'Список', immersive: 'Погружение',
    auto: 'Авто', bridge: 'Мост подключён', add: 'Добавить',
    welcome_title: 'Каждой игре — своё место',
    welcome_sub: 'Maltoria запускает Windows-игры и собирает вашу библиотеку.',
    step1_t: '1. Создайте или импортируйте Bottle', step1_d: 'Bottle — изолированные среды Windows; runtime можно установить позже.',
    step2_t: '2. Добавьте игры и выберите исполняемые файлы', step2_d: 'Повторно скачивать не нужно; название из метаданных не меняет путь запуска.',
    step3_t: '3. Выберите источники', step3_d: 'Дополните обложки, описания и персонажей; совпадения подтверждаете вы.',
    welcome_note: 'Сохраняются только настройки: без сканирования, загрузок и автоматического сбора.',
    skip: 'Пропустить', choose_src: 'Выбрать источники',
    settings: 'Настройки…', general: 'Общие',
    kill_t: 'Завершать все процессы при выходе', kill_d: 'Применяет это правило к запущенным программам Windows.',
    appearance: 'Оформление', dark: 'Тёмная', language: 'Язык', follow_sys: 'Как в системе',
    terminal: 'Предпочитаемый терминал', bottle_loc: 'Расположение Bottle', change: 'Изменить…',
    lib_section: 'Библиотека', lib_ui: 'Макет', lib_ui_d: 'Выберите вид или переключите его справа сверху.',
    grid_d: 'Компактная сетка всех обложек', list_d: 'Игры и история по строкам', imm_d: 'Крупный арт и полки',
    scan_title: 'Папки сканирования', scan_folders: 'Папки', add_folder: 'Добавить папку',
    quick_scan: 'Рекурсивное сканирование', done: 'Готово', add_folder_btn: 'Добавить папку',
    games_in: 'Игры в Bottle', view_all: 'Все в библиотеке',
    installed: 'Установленные программы', installed_d: 'Просматривать, закреплять или блокировать исполняемые файлы',
    btl_cfg: 'Конфигурация Bottle', btl_cfg_d: 'Версия Windows, графика, апскейлинг и окружение',
    procs: 'Запущенные процессы', procs_d: 'Просматривать или завершать процессы Wine этой Bottle',
    gcfg: 'Настройки игры', gcfg_d: 'Пресеты GameDB и рекомендации',
    open_c: 'Открыть C:', term: 'Терминал', winetricks: 'Winetricks…', run: 'Запустить…',
    auto_gfx: 'Графический бэкенд авто · Windows 11 · Wine',
    src_title: 'Выбрать источники',
    src_desc: 'Выберите платформу по умолчанию и уточните поля. Подтверждённые записи не перезаписываются.',
    default_src: 'Источник по умолчанию', follow_def: 'Как по умолчанию',
    name_info: 'Имя и сведения', summary: 'Описание', cover: 'Обложка', chars: 'Персонажи',
    char_note: 'Персонажи доступны только на Bangumi, VNDB и NextMoe.',
    allowed: 'Разрешённые платформы',
    search_note: 'Поиск отправляет название на выбранные платформы, чтобы вы подтвердили записи.',
    cancel: 'Отмена', save: 'Сохранить', collapse: 'Скрыть переопределения −',
    game_data: 'Карточка игры', online: 'Сопоставление и связи', draft: 'Связано сейчас (черновик)',
    unlink: 'Отвязать', search_plat: 'Платформа поиска', cn_title: 'Китайское название',
    link_id: 'Связать по ID / URL', search: 'Искать',
    search_hint: 'Ищите по имени или вставьте ID / URL для прямой связи.',
    manual: 'Ручное редактирование и обложка', edit_title: 'Изменить название', edit_sum: 'Изменить описание',
    manual_hint: 'Ручные значения важнее источника; выключение переключателя возвращает оригинал.',
    refresh_links: 'Обновить связи', save_data: 'Сохранить карточку',
    game_tr: 'Перевод', local: 'Локально', oauth: 'OAuth', api: 'API',
    providers: 'Провайдеры', no_prov: 'Нет провайдеров', no_prov_h: 'Нажмите «+ Добавить», чтобы открыть мастер',
    choose_ai: 'Как подключить ИИ-перевод', hover: 'Наведите курсор; нажмите для настройки',
    local_m: 'Локальная модель', local_d: 'Офлайн · бесплатно', oauth_m: 'Аккаунт OAuth', oauth_d: 'Вход в браузере · без ключа',
    api_m: 'Ключ API', api_d: 'Облачные модели · свой endpoint', start_cfg: 'Настроить', unused: 'Не включено в этой версии',
    wizard: 'Открыть мастер', custom_api: 'Ввести свой API',
    tab_wizard: 'Мастер', tab_prov: 'Провайдеры', tab_global: 'Общие настройки',
    capturing: 'Захват', prov_ctrl: 'Провайдер и захват', session: 'Активный сеанс',
    provider: 'Провайдер', arch: 'Архитектура', restore: 'Восстановить историю',
    start_scan: 'Запустить и сканировать', refresh: 'Обновить', attach: 'Подключить',
    detach: 'Отключить', stop: 'Стоп', presets: 'Настройки перевода',
    enable_tr: 'Включить перевод для этой игры', auto_hud: 'HUD при запуске', open_hud: 'Открыть HUD',
    proc_list: 'Процессы игры', proc_hint: 'Выберите полную запись (arch, PID, время) перед подключением.',
    preview: 'Предпросмотр субтитров', hooked: 'Захват: подключён', tr_done: 'Перевод: done', idle: 'Канал свободен',
    speaker: 'Говорящая: Кохару', original: 'Оригинал', translated: 'Перевод',
    win_ver: 'Версия Windows', build: 'Сборка', retina: 'Режим Retina', off: 'Выкл.',
    sync: 'Enhanced Sync', dpi: 'DPI экрана', launcher: 'Совместимость лаунчера', input: 'Ввод и контроллеры',
    gfx: 'Графика', setup: 'Режим', simple: 'Простой', backend: 'Графический бэкенд', recommend: 'Авто',
    dlss: 'Мост DLSS→MetalFX (только D3DMetal)', ctrl_panel: 'Панель управления', regedit: 'Редактор реестра', winecfg: 'Конфиг Wine',
    run_set: 'Запуск', program: 'Программа', locale: 'Локаль', inherit: 'Наследовать Bottle',
    args: 'Аргументы', args_h: 'Аргументы, напр. -windowed', env_pre: 'Пресет окружения', preset: 'Пресет',
    env_vars: 'Переменные окружения', var_n: 'Имя', var_v: 'Значение', add_env: 'Добавить переменную',
    overrides: 'Переопределения для программы', shortcut: 'Создать ярлык', reveal: 'Показать в Finder',
    search_comp: 'Поиск компонентов', search_c_ph: 'Поиск…', available: 'Доступные компоненты',
    install_sel: 'Установить выбранное', cjk: 'Шрифты CJK',
    continue_playing: 'Продолжить', launch: 'Запуск', details: 'Сведения', translation: 'Перевод',
    ai_settings: 'Настройки ИИ…', add_plus: '+ Добавить', session_now: 'Активный сеанс: demo001',
    linked_draft: 'Связано сейчас (черновик)', search_platforms: 'Платформа поиска', ymgal: 'YMGal',
    builtin: 'Встроенный (llama.cpp)', id_link: 'Связать по ID / URL', default_is: 'По умолчанию: Bangumi',
    src_line: 'Bangumi: китайские названия · VNDB: визуальные новеллы · Steam: магазин · YMGal · NextMoe',
    ollama: 'Ollama', no_key: 'Без ключа', deeplink: 'DeepSeek / OpenAI', claude_gem: 'Claude / Gemini',
    orig_title: 'Оригинальное название', sidebar: 'Боковая панель', add_game: 'Добавить игру', switch_view: 'Сменить вид', toggle_theme: 'Светлая / тёмная',
    studio: 'Студия', runtime: 'Среда', last_played: 'Последняя сессия', playtime: 'Время в игре',
    last7: 'Последние 7 дней', install_loc: 'Расположение', close: 'Закрыть', empty: 'Нет совпадений',
    single: 'Одна', dual: 'Две', view_all_n: 'Все в библиотеке',
    cap_onboarding: 'Первый запуск: сохранить источники без сканирования.',
    cap_settings: 'Общие: язык, тема, вид, мост.',
    cap_scan: 'Сканирование: папки, глубина, фильтры.',
    cap_bottle: 'Bottle: обложки, программы, настройки.',
    cap_sources: 'Источники: порядок и перезапись.',
    cap_metadata: 'Метаданные: название, обложка, описание, теги.',
    cap_translation: 'Перевод: провайдер, модель, язык.',
    cap_capture: 'Захват: процесс, хук, субтитры.',
    cap_configure: 'Конфиг Bottle: Wine, Windows, Retina, sync.',
    cap_run: 'Запуск: графика, переменные, аргументы.',
    cap_library: 'Сетка: области горячих клавиш.',
    cap_winetricks: 'Winetricks: проверьте Bottle и журналы.',
    cap_tr_entry: 'Учётные данные и настройки перевода',
    cap_run_locale: 'Локаль и переопределения игры',
    cap_wt_fonts: 'Шрифты и runtime Winetricks',
    cap_hook: 'Роли потоков LunaHook',
    cap_bottle_maint: 'Процессы и обслуживание Bottle'
  });

  function t(lang, key) {
    const dict = I18N[lang] || I18N.en;
    return dict[key] || I18N.en[key] || key;
  }

  function esc(s) {
    return String(s).replace(/[&<>"']/g, (c) => (
      { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]
    ));
  }

  const PORTS = [1, 2, 3, 4, 5, 6];
  const DEMO = [
    { title: 'Northwind Signal', studio: 'Horizon Works' },
    { title: 'Saltlight', studio: 'Atelier Demo' },
    { title: 'Quiet Frequency', studio: 'Sakura Soft' },
    { title: 'Emberline', studio: 'Demo Studio' },
    { title: 'Glass Harbour', studio: 'Horizon Works' },
    { title: 'Paper Lanterns', studio: 'Atelier Demo' }
  ];

  function traffic() {
    return '<span class="tl tl-r"></span><span class="tl tl-y"></span><span class="tl tl-g"></span>';
  }

  function sidebar(lang, active, compact) {
    const k = (key) => esc(t(lang, key));
    const item = (id, label, count, ic, bottle) => `
      <button class="gpui-nav-item${active === id ? ' active' : ''}" type="button">
        <span class="gpui-nav-item-left"><span class="rep-ic${bottle ? ' bottle' : ''}">${ic}</span>${compact ? '' : `<span>${label}</span>`}</span>
        ${compact ? '' : `<span class="gpui-nav-badge">${count}</span>`}
      </button>`;
    return `
      <aside class="gpui-sidebar${compact ? ' compact' : ''}">
        <div>
          <div class="gpui-nav-group">
            ${item('library', k('library'), 12, '⊞')}
            ${item('stats', k('stats'), 4, '▤')}
            ${item('launchers', k('launchers'), 3, '⌘')}
          </div>
          ${compact ? '' : `<div class="gpui-nav-section">${k('bottles')}</div>`}
          <div class="gpui-nav-group">
            ${item('galgame', 'galgame', 9, '⬡', true)}
            ${item('galgame2', 'galgame2', 3, '⬡', true)}
          </div>
        </div>
        <div class="gpui-sidebar-foot">
          ${compact ? '' : `<div class="gpui-bridge"><span class="gpui-bridge-dot"></span><span>${k('bridge')}</span></div>`}
          <div class="gpui-app-foot">
            ${compact
              ? '<span class="gpui-bridge-dot"></span>'
              : `<div class="gpui-app-id"><img src="assets/icon-light.png" alt=""><span>Maltoria</span></div>`}
            <span class="gpui-foot-tools">
              <button class="gpui-theme-btn" type="button">◐</button>
              <button class="gpui-theme-btn" type="button">⎋</button>
            </span>
          </div>
        </div>
      </aside>`;
  }

  function toolbar(lang) {
    const k = (key) => esc(t(lang, key));
    return `
      <button class="gpui-plus-btn" type="button">+</button>
      <button class="gpui-view-select" type="button">${k('grid')} <span class="rep-caret">▾</span></button>
      <span class="gpui-grid-slider-wrap"><input class="gpui-grid-slider" type="range" min="3" max="6" value="5" /></span>
      <span class="rep-auto">${k('auto')}</span>
      <button class="rep-more" type="button">···</button>
      <label class="gpui-search"><span>⌕</span>${k('search_ph')}</label>`;
  }

  function shell(lang, opts) {
    const k = (key) => esc(t(lang, key));
    const back = opts.back ? '<span class="rep-back">‹</span>' : '';
    const crumb = opts.crumb ? `<span class="rep-crumb">${opts.crumb}</span>` : '';
    return `
      <div class="gpui-window rep">
        <div class="gpui-titlebar">
          <div class="gpui-tb-left">
            <div class="traffic-lights">${traffic()}</div>
            <span class="gpui-sidebar-toggle">◧</span>
            ${back}
            <span class="gpui-tb-title">${opts.title || k('library')}</span>
            ${crumb}
          </div>
          <div class="gpui-tb-right">${opts.toolbar === false ? (opts.toolbarRight || '') : toolbar(lang)}</div>
        </div>
        <div class="gpui-body">
          ${opts.hideSidebar ? '' : sidebar(lang, opts.nav || 'library', opts.compact)}
          <div class="gpui-canvas">${opts.canvas}</div>
        </div>
      </div>`;
  }

  function wash() {
    const tiles = PORTS.concat(PORTS).slice(0, 8).map((n) =>
      `<img src="assets/port-${n}.jpg" alt="">`
    ).join('');
    return `<div class="rep-wash">${tiles}</div><div class="rep-overlay"></div>`;
  }

  function dialog(opts) {
    const close = opts.close === false ? '' : '<span class="rep-more">×</span>';
    const klass = ['rep-dialog', opts.wide ? 'wide' : '', opts.welcome ? 'welcome' : ''].filter(Boolean).join(' ');
    return `
      ${wash()}
      <div class="${klass}">
        ${opts.title ? `<div class="rep-dlg-head"><span>${opts.title}</span>${close}</div>` : ''}
        <div class="rep-dlg-body">${opts.body}</div>
        ${opts.footer ? `<div class="rep-dlg-foot">${opts.footer}</div>` : ''}
      </div>`;
  }

  function row(label, control, sub) {
    return `<div class="rep-row"><span><span class="lbl">${label}</span>${sub ? `<span class="sub">${sub}</span>` : ''}</span><span>${control}</span></div>`;
  }

  function sel(text) {
    return `<span class="rep-select">${text} <span class="rep-caret">▾</span></span>`;
  }

  function scenes(lang) {
    const k = (key) => esc(t(lang, key));
    return {
      onboarding: shell(lang, {
        canvas: dialog({
          welcome: true,
          close: false,
          body: `
            <div class="rep-h3">${k('welcome_title')}</div>
            <p class="rep-lead">${k('welcome_sub')}</p>
            <div class="rep-steps">
              <div><strong>${k('step1_t')}</strong><span>${k('step1_d')}</span></div>
              <div><strong>${k('step2_t')}</strong><span>${k('step2_d')}</span></div>
              <div><strong>${k('step3_t')}</strong><span>${k('step3_d')}</span></div>
            </div>
            <p class="rep-note">${k('welcome_note')}</p>`,
          footer: `<button type="button" class="rep-btn ghost">${k('skip')}</button><button type="button" class="rep-btn accent">${k('choose_src')}</button>`
        })
      }),
      settings: shell(lang, {
        title: k('settings'),
        back: true,
        toolbar: false,
        canvas: `
          <div class="rep-page">
            <div class="rep-sec-h">▾ ${k('general')}</div>
            <div class="rep-sec">
              ${row(k('kill_t'), '<span class="rep-switch on"></span>', k('kill_d'))}
              ${row(k('appearance'), sel(k('dark')))}
              ${row(k('language'), sel(k('follow_sys')))}
              ${row(k('terminal'), sel('Terminal'))}
              ${row(k('bottle_loc'), `<span class="rep-path">~/Library/Containers/com.daydalek.Maltoria/Bottles</span><button type="button" class="rep-btn tiny">${k('change')}</button>`)}
            </div>
            <div class="rep-sec-h">▾ ${k('lib_section')}</div>
            <div class="rep-sec">
              <div class="rep-view-head">${k('lib_ui')}<small>${k('lib_ui_d')}</small></div>
              <div class="rep-view-grid">
                <div class="rep-view-card on">
                  <div class="rep-preview grid"><i></i><i></i><i></i></div>
                  <b>${k('grid')}</b><span class="mark">✓</span>
                  <small>${k('grid_d')}</small>
                </div>
                <div class="rep-view-card">
                  <div class="rep-preview list"><i></i><i></i><i></i></div>
                  <b>${k('list')}</b>
                  <small>${k('list_d')}</small>
                </div>
                <div class="rep-view-card">
                  <div class="rep-preview imm"></div>
                  <b>${k('immersive')}</b>
                  <small>${k('imm_d')}</small>
                </div>
              </div>
            </div>
          </div>`
      }),
      scan: shell(lang, {
        canvas: dialog({
          title: k('scan_title'),
          body: `
            <div class="rep-sec-h">▾ ${k('scan_folders')}</div>
            ${row('~/Games', `<span class="rep-note" style="margin:0">${k('quick_scan')}</span>`)}
            <div class="rep-sec-h">${k('add_folder')}</div>
            <div class="rep-row"><span>~/Games</span></div>
            <div class="rep-center">${k('add_folder_btn')}</div>`,
          footer: `<button type="button" class="rep-btn accent">${k('done')}</button>`
        })
      }),
      bottle: shell(lang, {
        title: 'galgame',
        nav: 'galgame',
        toolbar: false,
        toolbarRight: '<button class="gpui-plus-btn" type="button">+</button><button class="rep-more" type="button">···</button>',
        canvas: `
          <div class="rep-page">
            <div class="rep-bottle-head">
              <span><b>${k('games_in')}</b><em>6</em></span>
              <span class="link">${k('view_all')} (6)</span>
            </div>
            <div class="rep-minis">${DEMO.map((g, i) => `
              <div><img src="assets/port-${PORTS[i]}.jpg" alt=""><span>${esc(g.title)}</span></div>
            `).join('')}</div>
            <div class="rep-menu">
              <div class="rep-menu-row"><span class="rep-menu-ico">▣</span><span><b>${k('installed')}</b><small>${k('installed_d')}</small></span><span class="chev">›</span></div>
              <div class="rep-menu-row"><span class="rep-menu-ico">☰</span><span><b>${k('btl_cfg')}</b><small>${k('btl_cfg_d')}</small></span><span class="chev">›</span></div>
              <div class="rep-menu-row"><span class="rep-menu-ico">⌁</span><span><b>${k('procs')}</b><small>${k('procs_d')}</small></span><span class="chev">›</span></div>
              <div class="rep-menu-row"><span class="rep-menu-ico">✶</span><span><b>${k('gcfg')}</b><small>${k('gcfg_d')}</small></span><span class="chev">›</span></div>
            </div>
            <div class="rep-page-foot">
              <span>${k('auto_gfx')}</span>
              <span class="btns">
                <button type="button" class="rep-btn">${k('open_c')}</button>
                <button type="button" class="rep-btn">${k('term')}</button>
                <button type="button" class="rep-btn">${k('winetricks')}</button>
                <button type="button" class="rep-btn">${k('run')}</button>
              </span>
            </div>
          </div>`
      }),
      sources: shell(lang, {
        canvas: dialog({
          title: k('src_title'),
          wide: true,
          body: `
            <p class="rep-lead">${k('src_desc')}</p>
            ${row(k('default_src'), sel('Bangumi'))}
            <p class="rep-note">${k('src_line')}</p>
            <div class="rep-center">${k('collapse')}</div>
            ${row(k('name_info'), sel(k('follow_def')))}
            ${row(k('summary'), sel(k('follow_def')))}
            ${row(k('cover'), sel(k('follow_def')))}
            ${row(k('chars'), sel(k('follow_def')))}
            <p class="rep-note">${k('char_note')}</p>
            <div class="rep-note">${k('allowed')}</div>
            <div class="rep-pills">
              <span class="rep-pill">✓ Bangumi</span>
              <span class="rep-pill">✓ VNDB</span>
              <span class="rep-pill">✓ Steam</span>
              <span class="rep-pill">✓ ${k('ymgal')}</span>
              <span class="rep-pill">✓ NextMoe</span>
            </div>
            <p class="rep-note">${k('search_note')}</p>`,
          footer: `<button type="button" class="rep-btn ghost">${k('cancel')}</button><button type="button" class="rep-btn accent">${k('save')}</button>`
        })
      }),
      metadata: shell(lang, {
        canvas: dialog({
          title: k('game_data'),
          wide: true,
          body: `
            <div class="rep-hero">
              <div class="rep-ph">⬡</div>
              <div>
                <b>${k('cn_title')}</b>
                <div class="rep-pills" style="margin-top:6px">
                  <span class="rep-tag">Bangumi · 123</span>
                  <span class="rep-tag">VNDB · v17</span>
                  <span class="rep-note" style="margin:0">${k('default_is')}</span>
                </div>
              </div>
            </div>
            <div class="rep-sec-h">▾ ${k('online')}</div>
            <div class="rep-note">${k('linked_draft')}</div>
            <div class="rep-link-row"><span class="rep-tag">Bangumi</span><span class="id">ID 123</span> ${k('cn_title')} <em>${k('unlink')}</em></div>
            <div class="rep-link-row"><span class="rep-tag">VNDB</span><span class="id">ID v17</span> ${k('orig_title')} <em>${k('unlink')}</em></div>
            <div class="rep-row"><span>${k('search_platforms')}</span></div>
            <div class="rep-pills">
              <span class="rep-pill on">Steam</span>
              <span class="rep-pill">Bangumi</span>
              <span class="rep-pill">VNDB</span>
              <span class="rep-pill">${k('ymgal')}</span>
              <span class="rep-pill">NextMoe</span>
            </div>
            <div class="rep-searchbar">
              <span class="box">⌕ ${k('cn_title')}</span>
              <span>${k('id_link')}</span>
              <button type="button" class="rep-btn accent tiny">${k('search')}</button>
            </div>
            <p class="rep-note">${k('search_hint')}</p>
            <div class="rep-sec-h">▾ ${k('manual')}</div>
            ${row(k('edit_title'), '<span class="rep-switch"></span>')}
            ${row(k('edit_sum'), '<span class="rep-switch"></span>')}
            <p class="rep-note">${k('manual_hint')}</p>`,
          footer: `<button type="button" class="rep-btn">${k('refresh_links')}</button><span style="flex:1"></span><button type="button" class="rep-btn ghost">${k('cancel')}</button><button type="button" class="rep-btn accent">${k('save_data')}</button>`
        })
      }),
      translation: shell(lang, {
        title: k('game_tr'),
        back: true,
        compact: true,
        toolbar: false,
        toolbarRight: `<span class="rep-seg"><span class="on">${k('tab_wizard')}</span><span>${k('tab_prov')}</span><span>${k('tab_global')}</span></span>`,
        canvas: `
          <div class="rep-page">
            <div class="rep-tr-top">
              <span class="rep-pill">${k('local')} 0</span>
              <span class="rep-pill">${k('oauth')} 0</span>
              <span class="rep-pill">${k('api')} 0</span>
            </div>
            <div class="rep-tr-layout">
              <div class="rep-sec">
                <div class="rep-row"><b>${k('providers')}</b><button type="button" class="rep-btn accent tiny">${k('add_plus')}</button></div>
                <p class="rep-note">${k('no_prov')}<br>${k('no_prov_h')}</p>
              </div>
              <div class="rep-sec">
                <div class="rep-view-head">✦ ${k('choose_ai')}<small>${k('hover')}</small></div>
                <div class="rep-ai-grid">
                  <div class="rep-ai on">
                    <span class="glyph">⚙</span>
                    <b>${k('local_m')}</b>
                    <small>${k('local_d')}</small>
                    <div class="rep-chips"><span class="rep-chip">${k('builtin')}</span><span class="rep-chip">${k('ollama')}</span></div>
                    <span class="go">${k('start_cfg')}</span>
                  </div>
                  <div class="rep-ai">
                    <span class="glyph purple">☺</span>
                    <b>${k('oauth_m')}</b>
                    <small>${k('oauth_d')}</small>
                    <div class="rep-chips"><span class="rep-chip">OAuth</span><span class="rep-chip">${k('no_key')}</span></div>
                    <span class="go">${k('unused')}</span>
                  </div>
                  <div class="rep-ai blue">
                    <span class="glyph">🔑</span>
                    <b>${k('api_m')}</b>
                    <small>${k('api_d')}</small>
                    <div class="rep-chips"><span class="rep-chip">${k('deeplink')}</span><span class="rep-chip">${k('claude_gem')}</span></div>
                    <span class="go">${k('start_cfg')}</span>
                  </div>
                </div>
                <div class="rep-tr-cta">
                  <button type="button" class="rep-btn accent">${k('wizard')}</button>
                  <span class="rep-note" style="margin:0">+ ${k('custom_api')}</span>
                </div>
              </div>
            </div>
          </div>`
      }),
      capture: shell(lang, {
        title: k('library'),
        compact: true,
        toolbar: false,
        toolbarRight: `<button class="gpui-view-select" type="button">⚙ ${k('ai_settings')}</button>`,
        canvas: `
          <div class="rep-page">
            <div class="rep-cap-head">
              <span class="rep-back">‹</span>
              <b>${k('game_tr')}</b>
              <span class="rep-tag">demo001</span>
              <span class="rep-live">${k('capturing')}</span>
            </div>
            <div class="rep-sec">
              <div class="rep-view-head">${k('prov_ctrl')}<small>${k('session_now')}</small></div>
              ${row(k('provider'), '<span class="rep-pill on">✓ PLaMo Translate · llama.cpp</span>')}
              ${row(k('arch'), `<span class="rep-pills"><span class="rep-pill on">✓ x64</span><span class="rep-pill">x86</span></span>`)}
              <div class="rep-btn-row">
                <span class="rep-btn tiny">${k('start_scan')}</span>
                <span class="rep-btn tiny">${k('refresh')}</span>
                <span class="rep-btn tiny">${k('attach')}</span>
                <span class="rep-btn tiny">${k('detach')}</span>
                <span class="rep-btn tiny danger">${k('stop')}</span>
              </div>
              ${row(k('presets'), `<span class="rep-pills"><span class="rep-pill on">✓ ${k('enable_tr')}</span><span class="rep-pill on">✓ ${k('auto_hud')}</span></span><span class="rep-btn tiny">${k('open_hud')}</span>`)}
            </div>
            <div class="rep-sec">
              <div class="rep-view-head">${k('proc_list')}<small>${k('proc_hint')}</small></div>
              <div class="rep-proc">✓ x64 · PID 3420 · <span class="path">C:\\Games\\demo001\\demo001.exe</span><span class="when">2026-11-24 21:30</span></div>
            </div>
            <div class="rep-sec">
              <div class="rep-view-head">${k('preview')}</div>
              <div class="rep-sub-meta">
                <span class="rep-pill">${k('hooked')}</span>
                <span class="rep-pill">${k('tr_done')}</span>
                <span class="rep-pill">${k('idle')}</span>
                <span class="rep-pill">${k('speaker')}</span>
              </div>
              <div class="rep-sub"><small>${k('original')}</small>${k('jp_line')}</div>
              <div class="rep-sub"><small>${k('translated')}</small>${k('zh_line')}</div>
            </div>
          </div>`
      }),
      configure: shell(lang, {
        title: 'galgame',
        crumb: `› ${k('btl_cfg')}`,
        nav: 'galgame',
        back: true,
        toolbar: false,
        toolbarRight: '<button class="gpui-plus-btn" type="button">+</button><button class="rep-more" type="button">···</button>',
        canvas: `
          <div class="rep-page">
            <div class="rep-sec-h">▾ Wine</div>
            <div class="rep-sec">
              ${row(k('win_ver'), sel('Windows 11'))}
              ${row(k('build'), '<span class="rep-input">26100</span>')}
              ${row(k('retina'), sel(k('off')))}
              ${row(k('sync'), sel('MSync'))}
              ${row(k('dpi'), '<span class="rep-input">96</span>')}
            </div>
            <div class="rep-sec-h">▸ ${k('launcher')}</div>
            <div class="rep-sec-h">▸ ${k('input')}</div>
            <div class="rep-sec-h">▾ ${k('gfx')}</div>
            <div class="rep-sec">
              ${row(k('setup'), sel(k('simple')))}
              ${row(k('backend'), sel(k('recommend')))}
              ${row(k('dlss'), '<span class="rep-switch"></span>')}
            </div>
            <div class="rep-page-foot">
              <span></span>
              <span class="btns">
                <button type="button" class="rep-btn">${k('ctrl_panel')}</button>
                <button type="button" class="rep-btn">${k('regedit')}</button>
                <button type="button" class="rep-btn">${k('winecfg')}</button>
              </span>
            </div>
          </div>`
      }),
      run: shell(lang, {
        canvas: dialog({
          title: k('run_set'),
          body: `
            <div class="rep-sec-h">▾ ${k('run_set')}</div>
            ${row(k('program'), '<span class="rep-note" style="margin:0">Northwind Signal</span>')}
            ${row(k('locale'), sel(k('inherit')))}
            ${row(k('args'), `<span class="rep-note" style="margin:0">${k('args_h')}</span>`)}
            <div class="rep-sec-h">▾ ${k('env_pre')}</div>
            ${row(k('preset'), sel(k('preset')))}
            <div class="rep-sec-h">▾ ${k('env_vars')}</div>
            <div class="rep-center">${k('add_env')}</div>
            <div class="rep-sec-h">▸ ${k('overrides')}</div>`,
          footer: `<button type="button" class="rep-btn">${k('shortcut')}</button><button type="button" class="rep-btn">${k('reveal')}</button><button type="button" class="rep-btn accent">${k('done')}</button>`
        })
      }),
      winetricks: shell(lang, {
        title: 'galgame',
        nav: 'galgame',
        canvas: dialog({
          title: 'Winetricks',
          body: `
            <div class="rep-sec-h">${k('search_comp')}</div>
            <div class="rep-input">${k('search_c_ph')}</div>
            <div class="rep-sec-h">▾ ${k('available')}</div>
            ${row('Visual C++ 2015–2022', '<span class="rep-switch"></span>')}
            ${row('DirectX 9', '<span class="rep-switch"></span>')}
            ${row('LAV Filters', '<span class="rep-switch"></span>')}
            ${row(k('cjk'), '<span class="rep-switch"></span>')}
            ${row('.NET Framework 4.8', '<span class="rep-switch"></span>')}`,
          footer: `<button type="button" class="rep-btn accent">${k('install_sel')}</button>`
        })
      }),
      library: shell(lang, {
        canvas: `<div class="rep-lib-grid">${PORTS.concat(PORTS).slice(0, 10).map((n, i) => `
          <div class="cell"><img src="assets/port-${n}.jpg" alt=""><span>${esc(DEMO[i % DEMO.length].title)}</span></div>
        `).join('')}</div>`
      })
    };
  }

  const CHAPTER_SCENES = {
    install: ['onboarding', 'settings'],
    bottles: ['scan', 'bottle'],
    metadata: ['sources', 'metadata'],
    translation: ['translation', 'capture'],
    runtime: ['configure', 'run'],
    shortcuts: ['library'],
    troubleshooting: []
  };

  const TROUBLE_SCENES = [
    { scene: 'translation', cap: 'cap_tr_entry' },
    { scene: 'run', cap: 'cap_run_locale' },
    { scene: 'winetricks', cap: 'cap_wt_fonts' },
    { scene: 'capture', cap: 'cap_hook' },
    { scene: 'bottle', cap: 'cap_bottle_maint' }
  ];

  const CAPTION_KEY = {
    onboarding: 'cap_onboarding',
    settings: 'cap_settings',
    scan: 'cap_scan',
    bottle: 'cap_bottle',
    sources: 'cap_sources',
    metadata: 'cap_metadata',
    translation: 'cap_translation',
    capture: 'cap_capture',
    configure: 'cap_configure',
    run: 'cap_run',
    library: 'cap_library',
    winetricks: 'cap_winetricks'
  };

  function renderScene(scene, lang) {
    const map = scenes(lang);
    return map[scene] || '';
  }

  function captionFor(scene, lang) {
    return t(lang, CAPTION_KEY[scene] || scene);
  }

  global.MaltoriaReplicas = {
    langs: LANGS,
    t,
    renderScene,
    captionFor,
    CHAPTER_SCENES,
    TROUBLE_SCENES
  };
})(window);
