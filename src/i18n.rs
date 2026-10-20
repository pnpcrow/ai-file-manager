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

    // Needle3 Local AI
    pub fn needle3_title(&self) -> &'static str {
        match self.lang {
            Language::Korean => "Needle3 로컬 의사결정 AI (초고속 내장 모델)",
            Language::English => "Needle3 Local Decision AI (Embedded Micro-Model)",
            Language::Japanese => "Needle3 ローカル意思決定 AI (高速内蔵モデル)",
            Language::ChineseSimplified => "Needle3 本地决策 AI (极速内置模型)",
            Language::Spanish => "IA de Decisión Local Needle3 (Modelo Integrado)",
            Language::German => "Needle3 Lokale Entscheidungs-KI (Integriertes Modell)",
        }
    }

    pub fn needle3_auto_organize(&self) -> &'static str {
        match self.lang {
            Language::Korean => "Needle3 자동 폴더 분류",
            Language::English => "Needle3 Auto Folder Classify",
            Language::Japanese => "Needle3 自動フォルダ分類",
            Language::ChineseSimplified => "Needle3 自动文件夹分类",
            Language::Spanish => "Clasificación Automática Needle3",
            Language::German => "Needle3 Auto-Ordnerklassifizierung",
        }
    }

    pub fn needle3_smart_rename(&self) -> &'static str {
        match self.lang {
            Language::Korean => "Needle3 파일 이름 일괄 정리",
            Language::English => "Needle3 Smart Batch Rename",
            Language::Japanese => "Needle3 一括スマート名前変更",
            Language::ChineseSimplified => "Needle3 批量智能重命名",
            Language::Spanish => "Renombrado Masivo Inteligente Needle3",
            Language::German => "Needle3 Intelligente Stapelumschreibung",
        }
    }

    pub fn needle3_conflict_resolver(&self) -> &'static str {
        match self.lang {
            Language::Korean => "Needle3 파일 충돌 분석 및 해결",
            Language::English => "Needle3 File Conflict Resolver",
            Language::Japanese => "Needle3 ファイル競合解決",
            Language::ChineseSimplified => "Needle3 文件冲突智能分析",
            Language::Spanish => "Resolutor de Conflictos Needle3",
            Language::German => "Needle3 Dateikonfliktlöser",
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
}
