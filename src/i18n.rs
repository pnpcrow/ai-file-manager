use crate::config::Language;

#[derive(Debug, Clone, Copy)]
pub struct I18n {
    pub lang: Language,
}

impl I18n {
    pub fn new(lang: Language) -> Self {
        Self { lang }
    }

    pub fn app_title(&self) -> &'static str {
        match self.lang {
            Language::Korean => "AI 커맨더 파일 매니저",
            Language::English => "AI Commander File Manager",
            Language::Japanese => "AI コマンダー ファイルマネージャー",
            Language::ChineseSimplified => "AI 指挥官文件管理器",
            Language::Spanish => "Gestor de Archivos AI Commander",
            Language::German => "AI Commander Dateimanager",
        }
    }

    pub fn menu_file(&self) -> &'static str {
        match self.lang {
            Language::Korean => "파일",
            Language::English => "File",
            Language::Japanese => "ファイル",
            Language::ChineseSimplified => "文件",
            Language::Spanish => "Archivo",
            Language::German => "Datei",
        }
    }

    pub fn menu_new_window(&self) -> &'static str {
        match self.lang {
            Language::Korean => "새 윈도우 열기 (Ctrl+N)",
            Language::English => "New Window (Ctrl+N)",
            Language::Japanese => "新しいウィンドウ (Ctrl+N)",
            Language::ChineseSimplified => "新建窗口 (Ctrl+N)",
            Language::Spanish => "Nueva Ventana (Ctrl+N)",
            Language::German => "Neues Fenster (Ctrl+N)",
        }
    }

    pub fn menu_new_tab(&self) -> &'static str {
        match self.lang {
            Language::Korean => "새 탭 열기 (Ctrl+T)",
            Language::English => "New Tab (Ctrl+T)",
            Language::Japanese => "新しいタブ (Ctrl+T)",
            Language::ChineseSimplified => "新建标签页 (Ctrl+T)",
            Language::Spanish => "Nueva Pestaña (Ctrl+T)",
            Language::German => "Neuer Tab (Ctrl+T)",
        }
    }

    pub fn menu_commander(&self) -> &'static str {
        match self.lang {
            Language::Korean => "커맨더 도구",
            Language::English => "Commander Tools",
            Language::Japanese => "コマンダーツール",
            Language::ChineseSimplified => "指挥官工具",
            Language::Spanish => "Herramientas Commander",
            Language::German => "Commander-Werkzeuge",
        }
    }

    pub fn menu_ai_agents(&self) -> &'static str {
        match self.lang {
            Language::Korean => "AI 에이전트",
            Language::English => "AI Agents",
            Language::Japanese => "AI エージェント",
            Language::ChineseSimplified => "AI 智能体",
            Language::Spanish => "Agentes IA",
            Language::German => "KI-Agenten",
        }
    }

    pub fn menu_terminal(&self) -> &'static str {
        match self.lang {
            Language::Korean => "내장 터미널 (TTY)",
            Language::English => "Terminal (TTY)",
            Language::Japanese => "内蔵ターミナル (TTY)",
            Language::ChineseSimplified => "内置终端 (TTY)",
            Language::Spanish => "Terminal (TTY)",
            Language::German => "Terminal (TTY)",
        }
    }

    pub fn menu_theme_layout(&self) -> &'static str {
        match self.lang {
            Language::Korean => "테마 및 레이아웃",
            Language::English => "Theme & Layout",
            Language::Japanese => "テーマとレイアウト",
            Language::ChineseSimplified => "主题与布局",
            Language::Spanish => "Tema y Diseño",
            Language::German => "Thema & Layout",
        }
    }

    pub fn menu_language(&self) -> &'static str {
        match self.lang {
            Language::Korean => "언어 (Language)",
            Language::English => "Language",
            Language::Japanese => "言語 (Language)",
            Language::ChineseSimplified => "语言 (Language)",
            Language::Spanish => "Idioma (Language)",
            Language::German => "Sprache (Language)",
        }
    }

    // Function Bar (Commander F3 - F8 + Space Preview)
    pub fn fn_preview(&self) -> &'static str {
        match self.lang {
            Language::Korean => "[Space] 미리보기",
            Language::English => "[Space] Quick Look",
            Language::Japanese => "[Space] クイックルック",
            Language::ChineseSimplified => "[Space] 快速预览",
            Language::Spanish => "[Space] Vista Rápida",
            Language::German => "[Space] Vorschau",
        }
    }

    pub fn fn_f3_view(&self) -> &'static str {
        match self.lang {
            Language::Korean => "F3 보기",
            Language::English => "F3 View",
            Language::Japanese => "F3 表示",
            Language::ChineseSimplified => "F3 查看",
            Language::Spanish => "F3 Ver",
            Language::German => "F3 Ansicht",
        }
    }

    pub fn fn_f4_edit(&self) -> &'static str {
        match self.lang {
            Language::Korean => "F4 편집",
            Language::English => "F4 Edit",
            Language::Japanese => "F4 編集",
            Language::ChineseSimplified => "F4 编辑",
            Language::Spanish => "F4 Editar",
            Language::German => "F4 Bearbeiten",
        }
    }

    pub fn fn_f5_copy(&self) -> &'static str {
        match self.lang {
            Language::Korean => "F5 복사",
            Language::English => "F5 Copy",
            Language::Japanese => "F5 コピー",
            Language::ChineseSimplified => "F5 复制",
            Language::Spanish => "F5 Copiar",
            Language::German => "F5 Kopieren",
        }
    }

    pub fn fn_f6_move(&self) -> &'static str {
        match self.lang {
            Language::Korean => "F6 이동/이름변경",
            Language::English => "F6 Move/Rename",
            Language::Japanese => "F6 移動/名前変更",
            Language::ChineseSimplified => "F6 移动/重命名",
            Language::Spanish => "F6 Mover/Renombrar",
            Language::German => "F6 Bewegen/Umbenennen",
        }
    }

    pub fn fn_f7_mkdir(&self) -> &'static str {
        match self.lang {
            Language::Korean => "F7 새 폴더",
            Language::English => "F7 New Folder",
            Language::Japanese => "F7 新規フォルダ",
            Language::ChineseSimplified => "F7 新建文件夹",
            Language::Spanish => "F7 Nueva Carpeta",
            Language::German => "F7 Neuer Ordner",
        }
    }

    pub fn fn_f8_delete(&self) -> &'static str {
        match self.lang {
            Language::Korean => "F8 삭제",
            Language::English => "F8 Delete",
            Language::Japanese => "F8 削除",
            Language::ChineseSimplified => "F8 删除",
            Language::Spanish => "F8 Eliminar",
            Language::German => "F8 Löschen",
        }
    }

    // Columns
    pub fn col_name(&self) -> &'static str {
        match self.lang {
            Language::Korean => "이름",
            Language::English => "Name",
            Language::Japanese => "名前",
            Language::ChineseSimplified => "名称",
            Language::Spanish => "Nombre",
            Language::German => "Name",
        }
    }

    pub fn col_ext(&self) -> &'static str {
        match self.lang {
            Language::Korean => "확장자",
            Language::English => "Ext",
            Language::Japanese => "拡張子",
            Language::ChineseSimplified => "扩展名",
            Language::Spanish => "Ext",
            Language::German => "Erw",
        }
    }

    pub fn col_type(&self) -> &'static str {
        match self.lang {
            Language::Korean => "종류",
            Language::English => "Type",
            Language::Japanese => "種類",
            Language::ChineseSimplified => "类型",
            Language::Spanish => "Tipo",
            Language::German => "Typ",
        }
    }

    pub fn col_size(&self) -> &'static str {
        match self.lang {
            Language::Korean => "크기",
            Language::English => "Size",
            Language::Japanese => "サイズ",
            Language::ChineseSimplified => "大小",
            Language::Spanish => "Tamaño",
            Language::German => "Größe",
        }
    }

    pub fn col_date(&self) -> &'static str {
        match self.lang {
            Language::Korean => "수정일",
            Language::English => "Modified",
            Language::Japanese => "更新日時",
            Language::ChineseSimplified => "修改日期",
            Language::Spanish => "Modificado",
            Language::German => "Geändert",
        }
    }

    // Local organize tools (rule-based)
    pub fn needle3_title(&self) -> &'static str {
        match self.lang {
            Language::Korean => "로컬 정리 도구 (규칙 기반)",
            Language::English => "Local Organize Tools (Rule-Based)",
            Language::Japanese => "ローカル整理ツール (ルールベース)",
            Language::ChineseSimplified => "本地整理工具 (基于规则)",
            Language::Spanish => "Herramientas de organización local (basadas en reglas)",
            Language::German => "Lokale Ordnungswerkzeuge (regelbasiert)",
        }
    }

    pub fn needle3_auto_organize(&self) -> &'static str {
        match self.lang {
            Language::Korean => "자동 폴더 분류",
            Language::English => "Auto Folder Classify",
            Language::Japanese => "自動フォルダ分類",
            Language::ChineseSimplified => "自动文件夹分类",
            Language::Spanish => "Clasificación automática de carpetas",
            Language::German => "Automatische Ordnerklassifizierung",
        }
    }

    pub fn needle3_smart_rename(&self) -> &'static str {
        match self.lang {
            Language::Korean => "파일 이름 일괄 정리",
            Language::English => "Batch Rename",
            Language::Japanese => "一括名前変更",
            Language::ChineseSimplified => "批量重命名",
            Language::Spanish => "Renombrado por lotes",
            Language::German => "Stapelumbenennung",
        }
    }

    pub fn needle3_conflict_resolver(&self) -> &'static str {
        match self.lang {
            Language::Korean => "파일 충돌 분석 및 해결",
            Language::English => "File Conflict Resolver",
            Language::Japanese => "ファイル競合の分析と解決",
            Language::ChineseSimplified => "文件冲突分析与解决",
            Language::Spanish => "Resolución de conflictos de archivos",
            Language::German => "Dateikonflikte analysieren und lösen",
        }
    }

    // Large AI Agent & Security Review
    pub fn large_ai_panel_title(&self) -> &'static str {
        match self.lang {
            Language::Korean => "AI 에이전트 프롬프트 & 스크립트 보안 검토",
            Language::English => "AI Agent Prompt & Script Security Gate",
            Language::Japanese => "AI エージェント & スクリプトセキュリティ検証",
            Language::ChineseSimplified => "AI 智能体提示词与脚本安全审查",
            Language::Spanish => "Agente IA y Revisión de Seguridad de Scripts",
            Language::German => "KI-Agent & Skript-Sicherheitsprüfung",
        }
    }

    pub fn ai_prompt_placeholder(&self) -> &'static str {
        match self.lang {
            Language::Korean => "현재 폴더에서 수행할 작업을 입력하세요 (예: '최근 7일 내 이미지 파일을 찾아 날짜별 폴더로 복사해줘', '로그 파일 압축해줘')...",
            Language::English => "Describe task for current directory (e.g., 'Find images modified in last 7 days and copy by date', 'Archive log files')...",
            Language::Japanese => "現在のフォルダで実行したい作業を入力してください...",
            Language::ChineseSimplified => "输入要在当前目录执行的任务（例如：按日期归档图片、清理临时文件）...",
            Language::Spanish => "Describa la tarea para el directorio actual...",
            Language::German => "Beschreiben Sie die Aufgabe für das aktuelle Verzeichnis...",
        }
    }

    pub fn ai_generate_script_btn(&self) -> &'static str {
        match self.lang {
            Language::Korean => "스크립트 생성 및 보안 검토 요청",
            Language::English => "Generate Script & Review Security",
            Language::Japanese => "スクリプト生成とセキュリティ検証",
            Language::ChineseSimplified => "生成脚本并进行安全审查",
            Language::Spanish => "Generar Script y Revisar Seguridad",
            Language::German => "Skript generieren & Sicherheit prüfen",
        }
    }

    pub fn ai_approve_execute_btn(&self) -> &'static str {
        match self.lang {
            Language::Korean => "✅ 스크립트 검토 완료 및 실행",
            Language::English => "✅ Approve & Execute Script",
            Language::Japanese => "✅ スクリプト承認・実行",
            Language::ChineseSimplified => "✅ 批准并执行脚本",
            Language::Spanish => "✅ Aprobar y Ejecutar Script",
            Language::German => "✅ Skript genehmigen & ausführen",
        }
    }

    pub fn ai_reject_btn(&self) -> &'static str {
        match self.lang {
            Language::Korean => "✖ 실행 취소 (폐기)",
            Language::English => "✖ Reject Script",
            Language::Japanese => "✖ キャンセル (破棄)",
            Language::ChineseSimplified => "✖ 拒绝执行",
            Language::Spanish => "✖ Rechazar Script",
            Language::German => "✖ Skript ablehnen",
        }
    }

    // Quick Look Preview & Image Quick Edit
    pub fn preview_window_title(&self) -> &'static str {
        match self.lang {
            Language::Korean => "빠른 미리보기 (Quick Look - Space)",
            Language::English => "Quick Look Preview (Space)",
            Language::Japanese => "クイックルック プレビュー (Space)",
            Language::ChineseSimplified => "快速预览窗口 (Space)",
            Language::Spanish => "Vista Previa Rápida (Space)",
            Language::German => "Schnellvorschau (Space)",
        }
    }

    pub fn image_quick_edit(&self) -> &'static str {
        match self.lang {
            Language::Korean => "이미지 간편 편집 (회전 / 리사이즈 / 변환)",
            Language::English => "Image Quick Edit (Rotate / Resize / Convert)",
            Language::Japanese => "画像クイック編集 (回転 / リサイズ / 変換)",
            Language::ChineseSimplified => "图片快速编辑 (旋转 / 缩放 / 转换)",
            Language::Spanish => "Edición Rápida de Imagen (Rotar / Redimensionar)",
            Language::German => "Bild-Schnellbearbeitung (Drehen / Skalieren)",
        }
    }

    pub fn rotate_cw(&self) -> &'static str {
        match self.lang {
            Language::Korean => "↻ 오른쪽 90° 회전",
            Language::English => "↻ Rotate 90° CW",
            Language::Japanese => "↻ 右へ 90° 回転",
            Language::ChineseSimplified => "↻ 顺时针旋转 90°",
            Language::Spanish => "↻ Rotar 90° Der",
            Language::German => "↻ 90° rechts drehen",
        }
    }

    pub fn rotate_ccw(&self) -> &'static str {
        match self.lang {
            Language::Korean => "↺ 왼쪽 90° 회전",
            Language::English => "↺ Rotate 90° CCW",
            Language::Japanese => "↺ 左へ 90° 回転",
            Language::ChineseSimplified => "↺ 逆时针旋转 90°",
            Language::Spanish => "↺ Rotar 90° Izq",
            Language::German => "↺ 90° links drehen",
        }
    }

    pub fn rotate_180(&self) -> &'static str {
        match self.lang {
            Language::Korean => "🔄 180° 회전",
            Language::English => "🔄 Rotate 180°",
            Language::Japanese => "🔄 180° 回転",
            Language::ChineseSimplified => "🔄 旋转 180°",
            Language::Spanish => "🔄 Rotar 180°",
            Language::German => "🔄 180° drehen",
        }
    }

    pub fn flip_horizontal(&self) -> &'static str {
        match self.lang {
            Language::Korean => "↔ 좌우 반전",
            Language::English => "↔ Flip Horizontal",
            Language::Japanese => "↔ 左右反転",
            Language::ChineseSimplified => "↔ 水平翻转",
            Language::Spanish => "↔ Voltear Horizontal",
            Language::German => "↔ Horizontal spiegeln",
        }
    }

    pub fn flip_vertical(&self) -> &'static str {
        match self.lang {
            Language::Korean => "↕ 상하 반전",
            Language::English => "↕ Flip Vertical",
            Language::Japanese => "↕ 上下反転",
            Language::ChineseSimplified => "↕ 垂直翻转",
            Language::Spanish => "↕ Voltear Vertical",
            Language::German => "↕ Vertikal spiegeln",
        }
    }

    pub fn quick_resize(&self) -> &'static str {
        match self.lang {
            Language::Korean => "📐 빠른 리사이즈",
            Language::English => "📐 Quick Resize",
            Language::Japanese => "📐 クイックリサイズ",
            Language::ChineseSimplified => "📐 快速调整大小",
            Language::Spanish => "📐 Redimensionar Rápido",
            Language::German => "📐 Schnell skalieren",
        }
    }

    // TTY Terminal
    pub fn tty_new_in_current_dir(&self) -> &'static str {
        match self.lang {
            Language::Korean => "+ 현재 폴더에서 새 터미널 열기",
            Language::English => "+ New Terminal in Current Dir",
            Language::Japanese => "+ 現在のフォルダで新しいターミナル",
            Language::ChineseSimplified => "+ 在当前目录打开新终端",
            Language::Spanish => "+ Nueva Terminal en Directorio Actual",
            Language::German => "+ Neues Terminal im aktuellen Ordner",
        }
    }

    pub fn tty_sync_dir(&self) -> &'static str {
        match self.lang {
            Language::Korean => "📂 현재 탐색기 폴더로 이동 (cd)",
            Language::English => "📂 Sync to Active Pane Dir (cd)",
            Language::Japanese => "📂 現在のペインへ移動 (cd)",
            Language::ChineseSimplified => "📂 同步到当前面板目录 (cd)",
            Language::Spanish => "📂 Sincronizar con Directorio Activo (cd)",
            Language::German => "📂 Zum aktiven Ordner wechseln (cd)",
        }
    }

    // Tabs & Windows
    pub fn move_tab_other_pane(&self) -> &'static str {
        match self.lang {
            Language::Korean => "⇄ 반대쪽 패널로 탭 이동",
            Language::English => "⇄ Move Tab to Other Pane",
            Language::Japanese => "⇄ 反対側のペインへタブ移動",
            Language::ChineseSimplified => "⇄ 移动标签页到另一面板",
            Language::Spanish => "⇄ Mover Pestaña al Otro Panel",
            Language::German => "⇄ Tab in anderes Panel verschieben",
        }
    }

    pub fn move_tab_to_window(&self) -> &'static str {
        match self.lang {
            Language::Korean => "🗔 다른 윈도우로 탭 이동",
            Language::English => "🗔 Move Tab to Window",
            Language::Japanese => "🗔 別のウィンドウへタブ移動",
            Language::ChineseSimplified => "🗔 移动标签页到其他窗口",
            Language::Spanish => "🗔 Mover Pestaña a Ventana",
            Language::German => "🗔 Tab in Fenster verschieben",
        }
    }

    /// The entry of `texts` for this language, in the order Korean, English, Japanese,
    /// Chinese (Simplified), Spanish, German.
    pub fn pick(&self, texts: [&'static str; 6]) -> &'static str {
        texts[match self.lang {
            Language::Korean => 0,
            Language::English => 1,
            Language::Japanese => 2,
            Language::ChineseSimplified => 3,
            Language::Spanish => 4,
            Language::German => 5,
        }]
    }

    /// The kind column and preview label of a file category.
    pub fn file_kind(&self, category: crate::fs_engine::FileCategory) -> &'static str {
        use crate::fs_engine::FileCategory as C;
        self.pick(match category {
            C::ParentDir => [
                "상위 폴더",
                "Parent folder",
                "親フォルダー",
                "上级文件夹",
                "Carpeta superior",
                "Übergeordneter Ordner",
            ],
            C::Directory => [
                "폴더",
                "Folder",
                "フォルダー",
                "文件夹",
                "Carpeta",
                "Ordner",
            ],
            C::Image => ["이미지", "Image", "画像", "图片", "Imagen", "Bild"],
            C::Video => ["동영상", "Video", "動画", "视频", "Vídeo", "Video"],
            C::Audio => ["오디오", "Audio", "オーディオ", "音频", "Audio", "Audio"],
            C::Pdf => [
                "PDF 문서",
                "PDF document",
                "PDF 文書",
                "PDF 文档",
                "Documento PDF",
                "PDF-Dokument",
            ],
            C::Document => ["문서", "Document", "文書", "文档", "Documento", "Dokument"],
            C::Text => ["텍스트", "Text", "テキスト", "文本", "Texto", "Text"],
            C::Code => [
                "소스 코드",
                "Source code",
                "ソースコード",
                "源代码",
                "Código fuente",
                "Quellcode",
            ],
            C::Archive => [
                "압축 파일",
                "Archive",
                "圧縮ファイル",
                "压缩文件",
                "Archivo comprimido",
                "Archiv",
            ],
            C::Executable => [
                "실행 파일",
                "Program",
                "実行ファイル",
                "可执行文件",
                "Ejecutable",
                "Programm",
            ],
            C::Binary => ["파일", "File", "ファイル", "文件", "Archivo", "Datei"],
        })
    }

    // Explorer layout (U2)
    pub fn nav_quick_access(&self) -> &'static str {
        self.pick([
            "빠른 접근",
            "Quick access",
            "クイックアクセス",
            "快速访问",
            "Acceso rápido",
            "Schnellzugriff",
        ])
    }

    pub fn nav_home(&self) -> &'static str {
        self.pick(["홈", "Home", "ホーム", "主目录", "Inicio", "Startseite"])
    }

    pub fn nav_desktop(&self) -> &'static str {
        self.pick([
            "바탕 화면",
            "Desktop",
            "デスクトップ",
            "桌面",
            "Escritorio",
            "Desktop",
        ])
    }

    pub fn nav_downloads(&self) -> &'static str {
        self.pick([
            "다운로드",
            "Downloads",
            "ダウンロード",
            "下载",
            "Descargas",
            "Downloads",
        ])
    }

    pub fn nav_documents(&self) -> &'static str {
        self.pick([
            "문서",
            "Documents",
            "ドキュメント",
            "文档",
            "Documentos",
            "Dokumente",
        ])
    }

    pub fn nav_pictures(&self) -> &'static str {
        self.pick(["사진", "Pictures", "ピクチャ", "图片", "Imágenes", "Bilder"])
    }

    pub fn nav_drives(&self) -> &'static str {
        self.pick([
            "드라이브",
            "Drives",
            "ドライブ",
            "驱动器",
            "Unidades",
            "Laufwerke",
        ])
    }

    pub fn nav_bookmarks(&self) -> &'static str {
        self.pick([
            "즐겨찾기",
            "Bookmarks",
            "お気に入り",
            "收藏夹",
            "Favoritos",
            "Favoriten",
        ])
    }

    pub fn nav_no_bookmarks(&self) -> &'static str {
        self.pick([
            "즐겨찾기가 없습니다",
            "No bookmarks yet",
            "お気に入りはありません",
            "还没有收藏",
            "Aún no hay favoritos",
            "Noch keine Favoriten",
        ])
    }

    pub fn nav_ai_tasks(&self) -> &'static str {
        self.pick([
            "AI 작업",
            "AI tasks",
            "AI 作業",
            "AI 任务",
            "Tareas de IA",
            "KI-Aufgaben",
        ])
    }

    pub fn ai_task_classify(&self) -> &'static str {
        self.pick([
            "분류 제안",
            "Suggest folders",
            "分類の提案",
            "分类建议",
            "Sugerir carpetas",
            "Ordner vorschlagen",
        ])
    }

    pub fn ai_task_rename(&self) -> &'static str {
        self.pick([
            "이름 정리",
            "Tidy names",
            "名前の整理",
            "整理名称",
            "Ordenar nombres",
            "Namen aufräumen",
        ])
    }

    pub fn ai_task_duplicates(&self) -> &'static str {
        self.pick([
            "중복 찾기",
            "Find duplicates",
            "重複を探す",
            "查找重复",
            "Buscar duplicados",
            "Duplikate finden",
        ])
    }

    pub fn ai_task_script(&self) -> &'static str {
        self.pick([
            "작업 스크립트",
            "Task script",
            "作業スクリプト",
            "任务脚本",
            "Script de tarea",
            "Aufgabenskript",
        ])
    }

    pub fn ai_panel_close(&self) -> &'static str {
        self.pick([
            "AI 패널 닫기",
            "Close the AI panel",
            "AI パネルを閉じる",
            "关闭 AI 面板",
            "Cerrar el panel de IA",
            "KI-Bereich schließen",
        ])
    }

    pub fn preview_pane(&self) -> &'static str {
        self.pick([
            "미리 보기",
            "Preview",
            "プレビュー",
            "预览",
            "Vista previa",
            "Vorschau",
        ])
    }

    pub fn preview_pane_toggle(&self) -> &'static str {
        self.pick([
            "미리 보기 창 보이기/숨기기",
            "Show or hide the preview pane",
            "プレビューウィンドウの表示/非表示",
            "显示或隐藏预览窗格",
            "Mostrar u ocultar la vista previa",
            "Vorschaubereich ein-/ausblenden",
        ])
    }

    pub fn preview_nothing(&self) -> &'static str {
        self.pick([
            "파일을 고르면 여기에 미리 보기가 나옵니다.",
            "Select a file to preview it here.",
            "ファイルを選ぶとここにプレビューが表示されます。",
            "选择文件后会在这里显示预览。",
            "Selecciona un archivo para verlo aquí.",
            "Wählen Sie eine Datei, um sie hier zu sehen.",
        ])
    }

    pub fn preview_open(&self) -> &'static str {
        self.pick(["열기", "Open", "開く", "打开", "Abrir", "Öffnen"])
    }

    pub fn preview_quick_look(&self) -> &'static str {
        self.pick([
            "크게 보기",
            "Quick Look",
            "クイックルック",
            "快速查看",
            "Vista rápida",
            "Schnellansicht",
        ])
    }

    pub fn preview_copy_path(&self) -> &'static str {
        self.pick([
            "경로 복사",
            "Copy path",
            "パスをコピー",
            "复制路径",
            "Copiar ruta",
            "Pfad kopieren",
        ])
    }

    pub fn preview_path_copied(&self) -> &'static str {
        self.pick([
            "경로를 복사했습니다",
            "Path copied",
            "パスをコピーしました",
            "已复制路径",
            "Ruta copiada",
            "Pfad kopiert",
        ])
    }

    pub fn preview_info(&self) -> &'static str {
        self.pick(["정보", "Details", "情報", "信息", "Detalles", "Details"])
    }

    pub fn preview_modified(&self) -> &'static str {
        self.pick([
            "수정한 날짜",
            "Modified",
            "更新日時",
            "修改日期",
            "Modificado",
            "Geändert",
        ])
    }

    pub fn preview_location(&self) -> &'static str {
        self.pick(["위치", "Location", "場所", "位置", "Ubicación", "Ort"])
    }

    pub fn preview_kind(&self) -> &'static str {
        self.pick(["종류", "Kind", "種類", "类型", "Tipo", "Art"])
    }

    pub fn preview_size(&self) -> &'static str {
        self.pick(["크기", "Size", "サイズ", "大小", "Tamaño", "Größe"])
    }

    pub fn search_in_folder(&self) -> &'static str {
        self.pick([
            "이 폴더에서 찾기",
            "Search this folder",
            "このフォルダーを検索",
            "在此文件夹中搜索",
            "Buscar en esta carpeta",
            "Diesen Ordner durchsuchen",
        ])
    }

    pub fn status_items(&self) -> &'static str {
        self.pick(["항목", "Items", "項目", "项目", "Elementos", "Elemente"])
    }

    pub fn status_selected(&self) -> &'static str {
        self.pick([
            "선택",
            "Selected",
            "選択",
            "已选",
            "Seleccionados",
            "Ausgewählt",
        ])
    }

    pub fn mode_explorer(&self) -> &'static str {
        self.pick([
            "탐색기",
            "Explorer",
            "エクスプローラー",
            "资源管理器",
            "Explorador",
            "Explorer",
        ])
    }

    pub fn mode_commander(&self) -> &'static str {
        self.pick([
            "커맨더 (2창)",
            "Commander (2 panes)",
            "コマンダー (2 画面)",
            "双栏 (2 窗格)",
            "Comandante (2 paneles)",
            "Commander (2 Bereiche)",
        ])
    }

    pub fn mode_commander3(&self) -> &'static str {
        self.pick([
            "커맨더 (3창)",
            "Commander (3 panes)",
            "コマンダー (3 画面)",
            "三栏 (3 窗格)",
            "Comandante (3 paneles)",
            "Commander (3 Bereiche)",
        ])
    }

    pub fn theme_light(&self) -> &'static str {
        self.pick([
            "밝은 테마",
            "Light theme",
            "ライトテーマ",
            "浅色主题",
            "Tema claro",
            "Helles Design",
        ])
    }

    pub fn theme_dark(&self) -> &'static str {
        self.pick([
            "어두운 테마",
            "Dark theme",
            "ダークテーマ",
            "深色主题",
            "Tema oscuro",
            "Dunkles Design",
        ])
    }

    pub fn theme_toggle(&self) -> &'static str {
        self.pick([
            "밝은/어두운 테마 바꾸기",
            "Switch light/dark theme",
            "ライト/ダークを切り替え",
            "切换浅色/深色主题",
            "Cambiar tema claro/oscuro",
            "Hell/Dunkel umschalten",
        ])
    }

    // Font setting (U2)
    pub fn font_section(&self) -> &'static str {
        self.pick(["글꼴", "Font", "フォント", "字体", "Fuente", "Schrift"])
    }

    pub fn font_default_note(&self) -> &'static str {
        self.pick([
            "기본 글꼴은 앱에 들어 있는 Pretendard입니다. 다른 글꼴 파일을 고르면 그 글꼴로 표시하고, 그 글꼴에 없는 글자는 Pretendard로 표시합니다.",
            "The default font is Pretendard, built into the app. If you pick another font file, the app uses it and shows characters it lacks in Pretendard.",
            "既定のフォントはアプリに内蔵の Pretendard です。別のフォントファイルを選ぶとそのフォントで表示し、含まれない文字は Pretendard で表示します。",
            "默认字体是应用内置的 Pretendard。选择其他字体文件后将使用该字体，其中没有的字符用 Pretendard 显示。",
            "La fuente predeterminada es Pretendard, incluida en la aplicación. Si eliges otro archivo de fuente, se usa ese y los caracteres que le falten se muestran con Pretendard.",
            "Die Standardschrift ist das in die App eingebaute Pretendard. Wählen Sie eine andere Schriftdatei, nutzt die App diese und zeigt fehlende Zeichen in Pretendard.",
        ])
    }

    pub fn font_in_use(&self) -> &'static str {
        self.pick([
            "지금 쓰는 글꼴",
            "Font in use",
            "使用中のフォント",
            "当前字体",
            "Fuente en uso",
            "Verwendete Schrift",
        ])
    }

    pub fn font_builtin(&self) -> &'static str {
        self.pick([
            "Pretendard (내장)",
            "Pretendard (built in)",
            "Pretendard (内蔵)",
            "Pretendard (内置)",
            "Pretendard (incluida)",
            "Pretendard (eingebaut)",
        ])
    }

    pub fn font_path_hint(&self) -> &'static str {
        self.pick([
            "글꼴 파일 경로 (.ttf, .otf, .ttc)",
            "Font file path (.ttf, .otf, .ttc)",
            "フォントファイルのパス (.ttf, .otf, .ttc)",
            "字体文件路径 (.ttf, .otf, .ttc)",
            "Ruta del archivo de fuente (.ttf, .otf, .ttc)",
            "Pfad der Schriftdatei (.ttf, .otf, .ttc)",
        ])
    }

    pub fn font_apply(&self) -> &'static str {
        self.pick(["적용", "Apply", "適用", "应用", "Aplicar", "Anwenden"])
    }

    pub fn font_use_selected(&self) -> &'static str {
        self.pick([
            "탐색기에서 고른 파일 쓰기",
            "Use the file selected in the explorer",
            "エクスプローラーで選んだファイルを使う",
            "使用在浏览器中选中的文件",
            "Usar el archivo seleccionado en el explorador",
            "Im Explorer gewählte Datei verwenden",
        ])
    }

    pub fn font_no_selection(&self) -> &'static str {
        self.pick([
            "탐색기에서 .ttf, .otf, .ttc 파일을 먼저 고르세요",
            "Select a .ttf, .otf or .ttc file in the explorer first",
            "先にエクスプローラーで .ttf、.otf、.ttc ファイルを選んでください",
            "请先在浏览器中选择 .ttf、.otf 或 .ttc 文件",
            "Primero selecciona un archivo .ttf, .otf o .ttc en el explorador",
            "Wählen Sie zuerst im Explorer eine .ttf-, .otf- oder .ttc-Datei",
        ])
    }

    pub fn font_reset(&self) -> &'static str {
        self.pick([
            "기본 글꼴로 되돌리기",
            "Back to the default font",
            "既定のフォントに戻す",
            "恢复默认字体",
            "Volver a la fuente predeterminada",
            "Zurück zur Standardschrift",
        ])
    }

    pub fn font_applied(&self) -> &'static str {
        self.pick([
            "글꼴을 바꿨습니다",
            "Font changed",
            "フォントを変更しました",
            "已更改字体",
            "Fuente cambiada",
            "Schrift geändert",
        ])
    }

    pub fn font_failed(&self) -> &'static str {
        self.pick([
            "이 글꼴은 쓸 수 없어 기본 글꼴(Pretendard)로 표시합니다",
            "This font cannot be used, so the default font (Pretendard) is shown",
            "このフォントは使えないため、既定のフォント (Pretendard) で表示します",
            "无法使用此字体，因此显示默认字体 (Pretendard)",
            "Esta fuente no se puede usar, así que se muestra la predeterminada (Pretendard)",
            "Diese Schrift ist nicht nutzbar, daher wird die Standardschrift (Pretendard) gezeigt",
        ])
    }
}

#[cfg(test)]
mod u2_tests {
    use super::*;

    const ALL: [Language; 6] = [
        Language::Korean,
        Language::English,
        Language::Japanese,
        Language::ChineseSimplified,
        Language::Spanish,
        Language::German,
    ];

    #[test]
    fn pick_follows_the_language_order() {
        let texts = ["ko", "en", "ja", "zh", "es", "de"];
        let got: Vec<_> = ALL.iter().map(|l| I18n::new(*l).pick(texts)).collect();
        assert_eq!(got, texts);
    }

    #[test]
    fn file_kinds_are_in_six_languages() {
        use crate::fs_engine::FileCategory as C;
        let all = [
            C::ParentDir,
            C::Directory,
            C::Image,
            C::Video,
            C::Audio,
            C::Pdf,
            C::Document,
            C::Text,
            C::Code,
            C::Archive,
            C::Executable,
            C::Binary,
        ];
        for c in all {
            let ko = I18n::new(Language::Korean).file_kind(c);
            assert_ne!(ko, I18n::new(Language::English).file_kind(c), "{c:?}");
            for lang in ALL {
                assert!(!I18n::new(lang).file_kind(c).is_empty());
            }
        }
        assert_eq!(
            I18n::new(Language::German).file_kind(C::Directory),
            "Ordner"
        );
    }

    /// Every U2 string exists in all six languages and is translated.
    #[test]
    fn u2_strings_are_in_six_languages() {
        let all: &[fn(&I18n) -> &'static str] = &[
            I18n::font_section,
            I18n::font_default_note,
            I18n::font_in_use,
            I18n::font_builtin,
            I18n::font_path_hint,
            I18n::font_apply,
            I18n::font_use_selected,
            I18n::font_no_selection,
            I18n::font_reset,
            I18n::font_applied,
            I18n::font_failed,
            I18n::nav_quick_access,
            I18n::nav_home,
            I18n::nav_desktop,
            I18n::nav_downloads,
            I18n::nav_documents,
            I18n::nav_pictures,
            I18n::nav_drives,
            I18n::nav_bookmarks,
            I18n::nav_no_bookmarks,
            I18n::nav_ai_tasks,
            I18n::ai_task_classify,
            I18n::ai_task_rename,
            I18n::ai_task_duplicates,
            I18n::ai_task_script,
            I18n::ai_panel_close,
            I18n::preview_pane,
            I18n::preview_pane_toggle,
            I18n::preview_nothing,
            I18n::preview_open,
            I18n::preview_quick_look,
            I18n::preview_copy_path,
            I18n::preview_path_copied,
            I18n::preview_info,
            I18n::preview_modified,
            I18n::preview_location,
            I18n::preview_kind,
            I18n::preview_size,
            I18n::search_in_folder,
            I18n::status_items,
            I18n::status_selected,
            I18n::mode_explorer,
            I18n::mode_commander,
            I18n::mode_commander3,
            I18n::theme_light,
            I18n::theme_dark,
            I18n::theme_toggle,
        ];
        for f in all {
            let texts: Vec<_> = ALL.iter().map(|l| f(&I18n::new(*l))).collect();
            assert!(texts.iter().all(|t| !t.trim().is_empty()), "{texts:?}");
            assert_ne!(texts[0], texts[1], "{texts:?}");
        }
    }
}
