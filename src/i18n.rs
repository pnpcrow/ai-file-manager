use crate::config::Language;
use crate::llm::launch::Role;
use crate::llm::manifest::ModelKind;

#[derive(Debug, Clone, Copy)]
pub struct I18n {
    pub lang: Language,
}

/// A label in the executable-metadata preview. The order is Korean, English,
/// Japanese, Chinese (Simplified), Spanish, German.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExeLabel {
    Format,
    FormatPe32,
    FormatPe32Plus,
    FormatElf,
    FormatMachO,
    FormatApp,
    FormatDesktop,
    FormatAppImage,
    Architecture,
    Kind,
    Class,
    Endian,
    OsAbi,
    ElfType,
    Machine,
    Interpreter,
    BuildId,
    Needed,
    ProductName,
    FileDescription,
    FileVersion,
    ProductVersion,
    FixedFileVersion,
    Company,
    OriginalFilename,
    VersionBlock,
    VersionInfo,
    Signer,
    Issuer,
    Validity,
    SignatureInfo,
    BundleName,
    BundleId,
    ShortVersion,
    BundleVersion,
    MainExecutable,
    TeamId,
    Identifier,
    FatArch,
    DesktopType,
    DesktopName,
    GenericName,
    Comment,
    Exec,
    Icon,
    Categories,
    Terminal,
    DesktopVersion,
    AppImageKind,
    AppStreamName,
    ArchiveInfo,
    Compression,
    Signature,
    Verify,
    SigNone,
    SigNoEmbedded,
    SigPresent,
    SigUnreadable,
    SigAdHoc,
    SigCert,
    SigBlock,
    VerifyBuild,
    VerifySkip,
    VerifyNoEmbedded,
    VerifyTrusted,
    VerifyUnchecked,
    VerifyMismatch,
    VerifyUntrustedRoot,
    VerifyExpired,
    VerifyChain,
    VerifyDistrusted,
    VerifyFailed,
    RevokeSkip,
    CouldNotRead,
    AppName,
    Version,
}

impl ExeLabel {
    fn texts(self) -> [&'static str; 6] {
        match self {
            Self::Format => ["형식", "Format", "形式", "格式", "Formato", "Format"],
            Self::FormatPe32 => ["PE32", "PE32", "PE32", "PE32", "PE32", "PE32"],
            Self::FormatPe32Plus => ["PE32+", "PE32+", "PE32+", "PE32+", "PE32+", "PE32+"],
            Self::FormatElf => ["ELF", "ELF", "ELF", "ELF", "ELF", "ELF"],
            Self::FormatMachO => ["Mach-O", "Mach-O", "Mach-O", "Mach-O", "Mach-O", "Mach-O"],
            Self::FormatApp => [
                "앱 번들",
                "App bundle",
                "アプリバンドル",
                "应用包",
                "Paquete de app",
                "App-Bundle",
            ],
            Self::FormatDesktop => [
                "데스크톱 항목",
                "Desktop entry",
                "デスクトップ項目",
                "桌面项",
                "Entrada de escritorio",
                "Desktop-Eintrag",
            ],
            Self::FormatAppImage => [
                "AppImage", "AppImage", "AppImage", "AppImage", "AppImage", "AppImage",
            ],
            Self::Architecture => [
                "아키텍처",
                "Architecture",
                "アーキテクチャ",
                "架构",
                "Arquitectura",
                "Architektur",
            ],
            Self::Kind => ["종류", "Kind", "種類", "种类", "Tipo", "Art"],
            Self::Class => ["클래스", "Class", "クラス", "类别", "Clase", "Klasse"],
            Self::Endian => [
                "엔디안",
                "Endian",
                "エンディアン",
                "字节序",
                "Endian",
                "Byte-Reihenfolge",
            ],
            Self::OsAbi => [
                "OS ABI",
                "OS ABI",
                "OS ABI",
                "OS ABI",
                "ABI del SO",
                "OS-ABI",
            ],
            Self::ElfType => [
                "ELF 종류",
                "ELF type",
                "ELF 種別",
                "ELF 类型",
                "Tipo ELF",
                "ELF-Typ",
            ],
            Self::Machine => ["머신", "Machine", "マシン", "机器", "Máquina", "Maschine"],
            Self::Interpreter => [
                "인터프리터",
                "Interpreter",
                "インタプリタ",
                "解释器",
                "Intérprete",
                "Interpreter",
            ],
            Self::BuildId => [
                "빌드 ID",
                "Build ID",
                "ビルド ID",
                "构建 ID",
                "ID de build",
                "Build-ID",
            ],
            Self::Needed => [
                "동적 의존성",
                "Dynamic dependencies",
                "動的依存",
                "动态依赖",
                "Dependencias dinámicas",
                "Dynamische Abhängigkeiten",
            ],
            Self::ProductName => [
                "제품 이름",
                "Product name",
                "製品名",
                "产品名称",
                "Nombre del producto",
                "Produktname",
            ],
            Self::FileDescription => [
                "파일 설명",
                "File description",
                "ファイル説明",
                "文件说明",
                "Descripción del archivo",
                "Dateibeschreibung",
            ],
            Self::FileVersion => [
                "파일 버전",
                "File version",
                "ファイル版",
                "文件版本",
                "Versión del archivo",
                "Dateiversion",
            ],
            Self::ProductVersion => [
                "제품 버전",
                "Product version",
                "製品版",
                "产品版本",
                "Versión del producto",
                "Produktversion",
            ],
            Self::FixedFileVersion => [
                "고정 버전",
                "Fixed version",
                "固定版",
                "固定版本",
                "Versión fija",
                "Feste Version",
            ],
            Self::Company => ["회사", "Company", "会社", "公司", "Empresa", "Firma"],
            Self::OriginalFilename => [
                "원래 파일 이름",
                "Original filename",
                "元のファイル名",
                "原始文件名",
                "Nombre original",
                "Ursprünglicher Dateiname",
            ],
            Self::VersionBlock => [
                "버전 블록",
                "Version block",
                "バージョンブロック",
                "版本块",
                "Bloque de versión",
                "Versionsblock",
            ],
            Self::VersionInfo => [
                "버전 정보",
                "Version info",
                "バージョン情報",
                "版本信息",
                "Información de versión",
                "Versionsinfo",
            ],
            Self::Signer => [
                "서명자",
                "Signer",
                "署名者",
                "签名者",
                "Firmante",
                "Signierer",
            ],
            Self::Issuer => [
                "발급자",
                "Issuer",
                "発行者",
                "颁发者",
                "Emisor",
                "Aussteller",
            ],
            Self::Validity => [
                "인증서 유효기간",
                "Certificate validity",
                "証明書の有効期限",
                "证书有效期",
                "Validez del certificado",
                "Zertifikatsgültigkeit",
            ],
            Self::SignatureInfo => [
                "서명 정보",
                "Signature info",
                "署名情報",
                "签名信息",
                "Información de firma",
                "Signaturinfo",
            ],
            Self::BundleName => [
                "번들 이름",
                "Bundle name",
                "バンドル名",
                "套件名称",
                "Nombre del paquete",
                "Bundle-Name",
            ],
            Self::BundleId => [
                "번들 ID",
                "Bundle ID",
                "バンドル ID",
                "套件 ID",
                "ID del paquete",
                "Bundle-ID",
            ],
            Self::ShortVersion => [
                "짧은 버전",
                "Short version",
                "短い版",
                "短版本",
                "Versión corta",
                "Kurzversion",
            ],
            Self::BundleVersion => [
                "번들 버전",
                "Bundle version",
                "バンドル版",
                "套件版本",
                "Versión del paquete",
                "Bundle-Version",
            ],
            Self::MainExecutable => [
                "주 실행 파일",
                "Main executable",
                "主実行ファイル",
                "主可执行文件",
                "Ejecutable principal",
                "Hauptprogramm",
            ],
            Self::TeamId => [
                "팀 ID",
                "Team ID",
                "チーム ID",
                "团队 ID",
                "ID de equipo",
                "Team-ID",
            ],
            Self::Identifier => [
                "식별자",
                "Identifier",
                "識別子",
                "标识符",
                "Identificador",
                "Kennung",
            ],
            Self::FatArch => [
                "조각 아키텍처",
                "Slice architectures",
                "スライスのアーキテクチャ",
                "切片架构",
                "Arquitecturas de los cortes",
                "Slice-Architekturen",
            ],
            Self::DesktopType => [
                "항목 종류",
                "Entry type",
                "項目の種類",
                "条目类型",
                "Tipo de entrada",
                "Eintragstyp",
            ],
            Self::DesktopName => ["이름", "Name", "名前", "名称", "Nombre", "Name"],
            Self::GenericName => [
                "일반 이름",
                "Generic name",
                "一般名",
                "通用名称",
                "Nombre genérico",
                "Allgemeiner Name",
            ],
            Self::Comment => ["설명", "Comment", "説明", "说明", "Comentario", "Kommentar"],
            Self::Exec => [
                "실행 문자열",
                "Exec string",
                "実行文字列",
                "执行字符串",
                "Cadena Exec",
                "Exec-Zeichenkette",
            ],
            Self::Icon => ["아이콘", "Icon", "アイコン", "图标", "Icono", "Symbol"],
            Self::Categories => [
                "분류",
                "Categories",
                "分類",
                "分类",
                "Categorías",
                "Kategorien",
            ],
            Self::Terminal => ["터미널", "Terminal", "端末", "终端", "Terminal", "Terminal"],
            Self::DesktopVersion => [
                "데스크톱 버전",
                "Desktop version",
                "デスクトップ版",
                "桌面版本",
                "Versión de escritorio",
                "Desktop-Version",
            ],
            Self::AppImageKind => [
                "AppImage 종류",
                "AppImage kind",
                "AppImage の種類",
                "AppImage 种类",
                "Tipo de AppImage",
                "AppImage-Art",
            ],
            Self::AppStreamName => [
                "AppStream 이름",
                "AppStream name",
                "AppStream 名",
                "AppStream 名称",
                "Nombre de AppStream",
                "AppStream-Name",
            ],
            Self::ArchiveInfo => [
                "내장 파일",
                "Embedded files",
                "内蔵ファイル",
                "内嵌文件",
                "Archivos incrustados",
                "Eingebettete Dateien",
            ],
            Self::Compression => [
                "압축 방식",
                "Compression",
                "圧縮方式",
                "压缩方式",
                "Compresión",
                "Kompression",
            ],
            Self::Signature => ["서명", "Signature", "署名", "签名", "Firma", "Signatur"],
            Self::Verify => [
                "검증",
                "Verification",
                "検証",
                "验证",
                "Verificación",
                "Prüfung",
            ],
            Self::SigNone => [
                "서명 없음",
                "No signature",
                "署名なし",
                "无签名",
                "Sin firma",
                "Keine Signatur",
            ],
            Self::SigNoEmbedded => [
                "내장 서명 없음",
                "No embedded signature",
                "埋め込み署名なし",
                "无内嵌签名",
                "Sin firma incrustada",
                "Keine eingebettete Signatur",
            ],
            Self::SigPresent => [
                "서명 있음(검증 아님)",
                "Signature present",
                "署名あり（未検証）",
                "有签名（未验证）",
                "Firma presente (sin comprobar)",
                "Signatur vorhanden",
            ],
            Self::SigUnreadable => [
                "서명 블록 있음, 인증서 읽기 실패",
                "Signature block present, certificate unreadable",
                "署名ブロックあり、証明書は読めなかった",
                "有签名块，未能读取证书",
                "Bloque de firma presente, certificado ilegible",
                "Signaturblock vorhanden, Zertifikat nicht lesbar",
            ],
            Self::SigAdHoc => [
                "ad-hoc 서명",
                "ad-hoc signature",
                "アドホック署名",
                "临时签名",
                "Firma ad hoc",
                "Ad-hoc-Signatur",
            ],
            Self::SigCert => [
                "인증서 서명 있음",
                "Certificate signature present",
                "証明書の署名あり",
                "有证书签名",
                "Hay firma de certificado",
                "Zertifikatssignatur vorhanden",
            ],
            Self::SigBlock => [
                "AppImage 서명 블록 있음",
                "AppImage signature block present",
                "AppImage 署名ブロックあり",
                "有 AppImage 签名块",
                "Hay bloque de firma AppImage",
                "AppImage-Signaturblock vorhanden",
            ],
            Self::VerifyBuild => [
                "검증 안 함(이 빌드에서는 확인 못 함)",
                "Not checked (this build cannot verify)",
                "未検証（このビルドでは確認できない）",
                "未验证（此构建无法检查）",
                "Sin comprobar (esta compilación no puede verificar)",
                "Nicht geprüft (dieser Build kann nicht prüfen)",
            ],
            Self::VerifySkip => [
                "검증 안 함",
                "Not checked",
                "未検証",
                "未验证",
                "Sin comprobar",
                "Nicht geprüft",
            ],
            Self::VerifyNoEmbedded => [
                "검증 안 함(내장 서명 없음)",
                "Not checked (no embedded signature)",
                "未検証（埋め込み署名なし）",
                "未验证（无内置签名）",
                "Sin comprobar (sin firma incrustada)",
                "Nicht geprüft (keine eingebettete Signatur)",
            ],
            Self::VerifyTrusted => [
                "검증됨",
                "Verified",
                "検証済み",
                "已验证",
                "Verificado",
                "Verifiziert",
            ],
            Self::VerifyUnchecked => [
                "확인 못 함",
                "Could not check",
                "確認できなかった",
                "无法确认",
                "No se pudo comprobar",
                "Konnte nicht prüfen",
            ],
            Self::VerifyMismatch => [
                "검증 실패(서명 불일치)",
                "Verification failed (signature mismatch)",
                "検証失敗（署名が一致しない）",
                "验证失败（签名不一致）",
                "Verificación fallida (la firma no coincide)",
                "Prüfung fehlgeschlagen (Signatur stimmt nicht überein)",
            ],
            Self::VerifyUntrustedRoot => [
                "검증 실패(신뢰하지 않는 루트)",
                "Verification failed (untrusted root)",
                "検証失敗（信頼しないルート）",
                "验证失败（不受信任的根）",
                "Verificación fallida (raíz no confiable)",
                "Prüfung fehlgeschlagen (nicht vertrauenswürdige Stammstelle)",
            ],
            Self::VerifyExpired => [
                "검증 실패(인증서 만료)",
                "Verification failed (certificate expired)",
                "検証失敗（証明書の期限切れ）",
                "验证失败（证书过期）",
                "Verificación fallida (certificado caducado)",
                "Prüfung fehlgeschlagen (Zertifikat abgelaufen)",
            ],
            Self::VerifyChain => [
                "검증 실패(인증서 체인)",
                "Verification failed (certificate chain)",
                "検証失敗（証明書チェーン）",
                "验证失败（证书链）",
                "Verificación fallida (cadena de certificados)",
                "Prüfung fehlgeschlagen (Zertifikatskette)",
            ],
            Self::VerifyDistrusted => [
                "검증 실패(신뢰하지 않는 서명)",
                "Verification failed (untrusted signature)",
                "検証失敗（信頼しない署名）",
                "验证失败（不受信任的签名）",
                "Verificación fallida (firma no confiable)",
                "Prüfung fehlgeschlagen (nicht vertrauenswürdige Signatur)",
            ],
            Self::VerifyFailed => [
                "검증 실패",
                "Verification failed",
                "検証失敗",
                "验证失败",
                "Verificación fallida",
                "Prüfung fehlgeschlagen",
            ],
            Self::RevokeSkip => [
                "인증서 폐기 여부는 확인 안 함",
                "Certificate revocation was not checked",
                "証明書の失効は確認していない",
                "未检查证书是否吊销",
                "No se comprobó si el certificado está revocado",
                "Der Widerruf des Zertifikats wurde nicht geprüft",
            ],
            Self::CouldNotRead => [
                "읽지 못함",
                "Could not read",
                "読めなかった",
                "未能读取",
                "No se pudo leer",
                "Konnte nicht gelesen werden",
            ],
            Self::AppName => [
                "앱 이름",
                "App name",
                "アプリ名",
                "应用名称",
                "Nombre de la app",
                "App-Name",
            ],
            Self::Version => [
                "버전",
                "Version",
                "バージョン",
                "版本",
                "Versión",
                "Version",
            ],
        }
    }
}

impl I18n {
    pub fn new(lang: Language) -> Self {
        Self { lang }
    }

    /// Whether the language is Korean, for text that has only Korean and English yet.
    pub fn is_ko(&self) -> bool {
        self.lang == Language::Korean
    }

    /// Korean or English, for callers that still pass `is_ko`.
    pub fn ko_or_en(is_ko: bool) -> Self {
        Self::new(if is_ko {
            Language::Korean
        } else {
            Language::English
        })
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

    pub fn fn_f6_cut(&self) -> &'static str {
        match self.lang {
            Language::Korean => "F6 잘라내기",
            Language::English => "F6 Cut",
            Language::Japanese => "F6 切り取り",
            Language::ChineseSimplified => "F6 剪切",
            Language::Spanish => "F6 Cortar",
            Language::German => "F6 Ausschneiden",
        }
    }

    /// File menu. F2 re-reads every open window, the same as the key.
    pub fn menu_refresh_all(&self) -> &'static str {
        self.pick([
            "모두 새로고침 (F2)",
            "Refresh All (F2)",
            "すべて更新 (F2)",
            "全部刷新 (F2)",
            "Actualizar todo (F2)",
            "Alles aktualisieren (F2)",
        ])
    }

    /// Edit menu and the file-list menu. F5 and Ctrl+C are the same copy.
    pub fn menu_copy(&self) -> &'static str {
        self.pick([
            "복사 (F5 / Ctrl+C)",
            "Copy (F5 / Ctrl+C)",
            "コピー (F5 / Ctrl+C)",
            "复制 (F5 / Ctrl+C)",
            "Copiar (F5 / Ctrl+C)",
            "Kopieren (F5 / Strg+C)",
        ])
    }

    /// F6 and Ctrl+X put the selection on the clipboard as a cut.
    pub fn menu_cut(&self) -> &'static str {
        self.pick([
            "잘라내기 (F6 / Ctrl+X)",
            "Cut (F6 / Ctrl+X)",
            "切り取り (F6 / Ctrl+X)",
            "剪切 (F6 / Ctrl+X)",
            "Cortar (F6 / Ctrl+X)",
            "Ausschneiden (F6 / Strg+X)",
        ])
    }

    /// Show the selection in the desktop file manager.
    pub fn menu_reveal_in_explorer(&self) -> &'static str {
        self.pick([
            "기본 탐색기에서 열기",
            "Open in File Explorer",
            "エクスプローラーで表示",
            "在文件资源管理器中显示",
            "Abrir en el Explorador de archivos",
            "Im Explorer anzeigen",
        ])
    }

    /// Ctrl+V pastes into the folder of the active pane.
    pub fn menu_paste(&self) -> &'static str {
        self.pick([
            "붙여넣기 (Ctrl+V)",
            "Paste (Ctrl+V)",
            "貼り付け (Ctrl+V)",
            "粘贴 (Ctrl+V)",
            "Pegar (Ctrl+V)",
            "Einfügen (Strg+V)",
        ])
    }

    /// Ctrl+F5, the direct copy F5 used to do.
    pub fn menu_copy_to_other_tab(&self) -> &'static str {
        self.pick([
            "옆 탭으로 복사 (Ctrl+F5)",
            "Copy to the Other Tab (Ctrl+F5)",
            "隣のタブへコピー (Ctrl+F5)",
            "复制到旁边的标签页 (Ctrl+F5)",
            "Copiar a la otra pestaña (Ctrl+F5)",
            "In den anderen Tab kopieren (Strg+F5)",
        ])
    }

    /// Ctrl+F6, the direct move F6 used to do.
    pub fn menu_move_to_other_tab(&self) -> &'static str {
        self.pick([
            "옆 탭으로 이동 (Ctrl+F6)",
            "Move to the Other Tab (Ctrl+F6)",
            "隣のタブへ移動 (Ctrl+F6)",
            "移动到旁边的标签页 (Ctrl+F6)",
            "Mover a la otra pestaña (Ctrl+F6)",
            "In den anderen Tab verschieben (Strg+F6)",
        ])
    }

    pub fn status_clipboard_copied(&self, count: usize) -> String {
        match self.lang {
            Language::Korean => format!("클립보드에 {count}개 항목을 복사했습니다"),
            Language::English => format!("Copied {count} item(s) to the clipboard"),
            Language::Japanese => format!("クリップボードに {count} 件コピーしました"),
            Language::ChineseSimplified => format!("已将 {count} 个项目复制到剪贴板"),
            Language::Spanish => format!("Se copiaron {count} elementos al portapapeles"),
            Language::German => format!("{count} Elemente in die Zwischenablage kopiert"),
        }
    }

    pub fn status_clipboard_cut(&self, count: usize) -> String {
        match self.lang {
            Language::Korean => format!("클립보드에 {count}개 항목을 잘라 냈습니다"),
            Language::English => format!("Cut {count} item(s) to the clipboard"),
            Language::Japanese => format!("クリップボードに {count} 件切り取りました"),
            Language::ChineseSimplified => format!("已将 {count} 个项目剪切到剪贴板"),
            Language::Spanish => format!("Se cortaron {count} elementos al portapapeles"),
            Language::German => format!("{count} Elemente in die Zwischenablage ausgeschnitten"),
        }
    }

    pub fn status_clipboard_rejected(&self) -> &'static str {
        self.pick([
            "경로에 . 또는 .. 가 있는 주소는 붙이지 않았습니다",
            "A file address containing . or .. was not pasted",
            ". または .. を含むアドレスは貼り付けませんでした",
            "未粘贴包含 . 或 .. 的文件地址",
            "No se pegó una dirección que contiene . o ..",
            "Eine Adresse mit . oder .. wurde nicht eingefügt",
        ])
    }

    pub fn status_settings_not_a_folder(&self) -> &'static str {
        self.pick([
            "설정 탭에는 파일을 두거나 새로 만들 수 없습니다",
            "The settings tab cannot receive or create files",
            "設定タブにはファイルを置いたり作ったりできません",
            "无法在设置标签页放置或新建文件",
            "La pestaña de ajustes no puede recibir ni crear archivos",
            "Auf dem Einstellungen-Tab können keine Dateien abgelegt oder erstellt werden",
        ])
    }

    pub fn status_dest_not_absolute(&self) -> &'static str {
        self.pick([
            "도착지가 절대 경로가 아니라 파일을 두지 않았습니다",
            "The destination is not an absolute path, so nothing was written",
            "移動先が絶対パスではないため、ファイルは置きませんでした",
            "目标不是绝对路径，因此未写入文件",
            "El destino no es una ruta absoluta, así que no se escribió nada",
            "Das Ziel ist kein absoluter Pfad, daher wurde nichts geschrieben",
        ])
    }

    pub fn status_same_folder_move(&self) -> &'static str {
        self.pick([
            "같은 폴더라 옮기지 않았습니다",
            "Already in this folder, so nothing was moved",
            "同じフォルダーなので移動しませんでした",
            "已在此文件夹中，因此未移动",
            "Ya está en esta carpeta, así que no se movió nada",
            "Bereits in diesem Ordner, daher wurde nichts verschoben",
        ])
    }

    pub fn status_copy_names_full(&self) -> &'static str {
        self.pick([
            "비어 있는 복사본 이름이 없어 복사하지 않았습니다",
            "Every copy name is taken, so nothing was copied",
            "空いているコピー名がないため、コピーしませんでした",
            "没有空闲的副本名称，因此未复制",
            "No queda ningún nombre de copia libre, así que no se copió nada",
            "Es ist kein freier Kopiename mehr übrig, daher wurde nichts kopiert",
        ])
    }

    pub fn status_shortcuts_partial(&self, made: usize) -> String {
        let n = made.to_string();
        match self.lang {
            Language::Korean => format!("바로 가기 {n}개를 만들었습니다"),
            Language::English => format!("Created {n} shortcut(s)"),
            Language::Japanese => format!("ショートカットを{n}個作りました"),
            Language::ChineseSimplified => format!("已创建 {n} 个快捷方式"),
            Language::Spanish => format!("Se crearon {n} acceso(s) directo(s)"),
            Language::German => format!("{n} Verknüpfung(en) erstellt"),
        }
    }

    pub fn status_moved_to(&self, count: usize, dest: &str) -> String {
        match self.lang {
            Language::Korean => format!("{count}개 항목을 {dest}(으)로 옮겼습니다"),
            Language::English => format!("Moved {count} item(s) to {dest}"),
            Language::Japanese => format!("{count} 件を {dest} へ移動しました"),
            Language::ChineseSimplified => format!("已将 {count} 个项目移动到 {dest}"),
            Language::Spanish => {
                if count == 1 {
                    format!("Se movió 1 elemento a {dest}")
                } else {
                    format!("Se movieron {count} elementos a {dest}")
                }
            }
            Language::German => format!("{count} Element(e) nach {dest} verschoben"),
        }
    }

    pub fn status_copied_to(&self, count: usize, dest: &str) -> String {
        match self.lang {
            Language::Korean => format!("{count}개 항목을 {dest}(으)로 복사했습니다"),
            Language::English => format!("Copied {count} item(s) to {dest}"),
            Language::Japanese => format!("{count} 件を {dest} へコピーしました"),
            Language::ChineseSimplified => format!("已将 {count} 个项目复制到 {dest}"),
            Language::Spanish => {
                if count == 1 {
                    format!("Se copió 1 elemento a {dest}")
                } else {
                    format!("Se copiaron {count} elementos a {dest}")
                }
            }
            Language::German => format!("{count} Element(e) nach {dest} kopiert"),
        }
    }

    pub fn status_same_folder_skipped(&self, skipped: usize) -> String {
        let n = skipped.to_string();
        match self.lang {
            Language::Korean => format!("같은 폴더 {n}개는 옮기지 않았습니다"),
            Language::English => format!("{n} already in this folder were not moved"),
            Language::Japanese => format!("同じフォルダーの{n}個は移動しませんでした"),
            Language::ChineseSimplified => format!("同一文件夹中的 {n} 项未移动"),
            Language::Spanish => format!("{n} que ya estaban en esta carpeta no se movieron"),
            Language::German => format!("{n} im selben Ordner wurden nicht verschoben"),
        }
    }

    pub fn status_shortcut_names_full(&self) -> &'static str {
        self.pick([
            "비어 있는 바로 가기 이름이 없어 만들지 않았습니다",
            "Every shortcut name is taken, so nothing was created",
            "空いているショートカット名がないため、作りませんでした",
            "没有空闲的快捷方式名称，因此未创建",
            "No queda ningún nombre de acceso directo libre, así que no se creó nada",
            "Es ist kein freier Verknüpfungsname mehr übrig, daher wurde nichts erstellt",
        ])
    }

    pub fn status_clipboard_empty(&self) -> &'static str {
        self.pick([
            "클립보드에 붙여넣을 파일이 없습니다",
            "The clipboard has no files to paste",
            "クリップボードに貼り付けるファイルがありません",
            "剪贴板中没有可粘贴的文件",
            "El portapapeles no tiene archivos para pegar",
            "Die Zwischenablage enthält keine Dateien zum Einfügen",
        ])
    }

    /// A folder was pasted or moved onto itself or into a folder inside it.
    pub fn status_copy_into_itself(&self) -> &'static str {
        self.pick([
            "폴더를 자기 자신이나 그 안에 있는 폴더로는 복사하거나 옮길 수 없습니다",
            "A folder cannot be copied or moved into itself or into a folder inside it",
            "フォルダーを自分自身やその中のフォルダーへコピー・移動することはできません",
            "不能将文件夹复制或移动到自身或其内部的文件夹",
            "No se puede copiar ni mover una carpeta a sí misma ni a una carpeta que está dentro",
            "Ein Ordner kann nicht in sich selbst oder in einen Unterordner kopiert oder verschoben werden",
        ])
    }

    pub fn status_clipboard_failed(&self) -> &'static str {
        self.pick([
            "클립보드를 열지 못했습니다",
            "Could not use the clipboard",
            "クリップボードを使えませんでした",
            "无法使用剪贴板",
            "No se pudo usar el portapapeles",
            "Die Zwischenablage ließ sich nicht verwenden",
        ])
    }

    /// `Failed to create {path}` from a copy that could not make a parent.
    pub fn failed_to_create(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("만들지 못했습니다: {path}"),
            Language::English => format!("Failed to create {path}"),
            Language::Japanese => format!("作成できませんでした: {path}"),
            Language::ChineseSimplified => format!("未能创建: {path}"),
            Language::Spanish => format!("No se pudo crear: {path}"),
            Language::German => format!("Erstellen fehlgeschlagen: {path}"),
        }
    }

    /// `Failed to refresh the link copy lock {path}` when the lock time
    /// could not be moved. The operating-system sentence is appended by
    /// [`Self::copy_error`] and is not part of this phrase.
    pub fn failed_to_refresh_lock(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("링크 복사 락 시간을 고치지 못했습니다: {path}"),
            Language::English => format!("Failed to refresh the link copy lock {path}"),
            Language::Japanese => format!("リンクコピーのロック時刻を更新できませんでした: {path}"),
            Language::ChineseSimplified => format!("未能更新链接复制锁的时间: {path}"),
            Language::Spanish => {
                format!("No se pudo actualizar la hora del bloqueo de la copia de enlace: {path}")
            }
            Language::German => {
                format!("Die Zeit der Link-Kopie-Sperre ließ sich nicht aktualisieren: {path}")
            }
        }
    }

    /// `No free name beside {path}` when every keep-both suffix is taken.
    pub fn no_free_name_beside(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("{path} 옆에 빈 이름이 없습니다"),
            Language::English => format!("No free name beside {path}"),
            Language::Japanese => format!("{path} の隣に空いている名前がありません"),
            Language::ChineseSimplified => format!("{path} 旁边没有空余的名字"),
            Language::Spanish => format!("No hay un nombre libre junto a {path}"),
            Language::German => format!("Kein freier Name neben {path}"),
        }
    }

    /// App phrases in a copy error, in this language. A create failure and a
    /// failed lock refresh pass the path and the operating-system sentence
    /// separately. The sentence stays as the engine received it.
    pub fn copy_error(&self, err: &crate::fs_engine::CopyReport) -> String {
        if let Some((path, os_err)) = err.failed_create() {
            let phrase = self.failed_to_create(path);
            if os_err.is_empty() {
                return phrase;
            }
            return format!("{phrase}: {os_err}");
        }
        if let Some((path, os_err)) = err.failed_refresh_lock() {
            let phrase = self.failed_to_refresh_lock(path);
            if os_err.is_empty() {
                return phrase;
            }
            return format!("{phrase}: {os_err}");
        }
        if let Some(path) = err.strip_prefix("No free name beside ") {
            return self.no_free_name_beside(path);
        }
        if err.as_ref() == crate::conflict_auto::PARK_FAILED {
            return self.conflict_park_failed();
        }
        err.to_string()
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

    /// F8 and the Delete menu send the selection to the trash. Shift+F8 is
    /// the permanent-delete confirmation, which uses [`Self::dlg_delete`].
    pub fn fn_f8_delete(&self) -> &'static str {
        match self.lang {
            Language::Korean => "F8 휴지통",
            Language::English => "F8 Trash",
            Language::Japanese => "F8 ごみ箱",
            Language::ChineseSimplified => "F8 回收站",
            Language::Spanish => "F8 Papelera",
            Language::German => "F8 Papierkorb",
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
            Language::Korean => "AI 작업",
            Language::English => "AI task",
            Language::Japanese => "AI 作業",
            Language::ChineseSimplified => "AI 任务",
            Language::Spanish => "Tarea de IA",
            Language::German => "KI-Aufgabe",
        }
    }

    pub fn ai_prompt_placeholder(&self) -> &'static str {
        match self.lang {
            Language::Korean => "무엇을 할까요?",
            Language::English => "What should I do?",
            Language::Japanese => "何をしますか？",
            Language::ChineseSimplified => "要做什么？",
            Language::Spanish => "¿Qué hago?",
            Language::German => "Was soll ich tun?",
        }
    }

    pub fn ai_generate_script_btn(&self) -> &'static str {
        match self.lang {
            Language::Korean => "보내기",
            Language::English => "Send",
            Language::Japanese => "送信",
            Language::ChineseSimplified => "发送",
            Language::Spanish => "Enviar",
            Language::German => "Senden",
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

    pub fn ai_route_heading(&self) -> &'static str {
        self.pick([
            "요청 경로",
            "Where requests go",
            "リクエストの送信先",
            "请求发往",
            "Destino de las solicitudes",
            "Wohin Anfragen gehen",
        ])
    }

    pub fn ai_connections_button(&self) -> &'static str {
        self.pick([
            "AI 연결 설정",
            "AI connections",
            "AI 接続設定",
            "AI 连接设置",
            "Conexiones de IA",
            "KI-Verbindungen",
        ])
    }

    pub fn ai_route_external(&self) -> &'static str {
        self.pick([
            "외부 전송",
            "Sent outside",
            "外部に送信",
            "发送到外部",
            "Se envía fuera",
            "Wird nach außen gesendet",
        ])
    }

    pub fn ai_route_this_pc(&self) -> &'static str {
        self.pick([
            "내 PC의 서버",
            "Server on this PC",
            "この PC のサーバー",
            "本机服务器",
            "Servidor en este PC",
            "Server auf diesem PC",
        ])
    }

    pub fn ai_route_local(&self) -> &'static str {
        self.pick([
            "로컬 모델",
            "Local model",
            "ローカルモデル",
            "本地模型",
            "Modelo local",
            "Lokales Modell",
        ])
    }

    pub fn ai_route_rules(&self) -> &'static str {
        self.pick([
            "AI 연결 없음",
            "No AI connection",
            "AI 接続なし",
            "无 AI 连接",
            "Sin conexión de IA",
            "Keine KI-Verbindung",
        ])
    }

    pub fn ai_route_rules_hint(&self) -> &'static str {
        self.pick([
            "스크립트 생성이 꺼져 있습니다.",
            "Script generation is off.",
            "スクリプト生成はオフです。",
            "脚本生成已关闭。",
            "La generación de scripts está desactivada.",
            "Die Skripterzeugung ist aus.",
        ])
    }

    pub fn ai_context_line(&self, dir: &str, selected: usize) -> String {
        match self.lang {
            Language::Korean => format!("{dir} · 선택 {selected}개"),
            Language::English => format!("{dir} · {selected} selected"),
            Language::Japanese => format!("{dir} · {selected} 件選択"),
            Language::ChineseSimplified => format!("{dir} · 已选 {selected} 项"),
            Language::Spanish => format!("{dir} · {selected} seleccionados"),
            Language::German => format!("{dir} · {selected} ausgewählt"),
        }
    }

    pub fn ai_disconnected(&self, secs: u64) -> String {
        match self.lang {
            Language::Korean => format!("끊김 ({secs}초 뒤 다시 시도)"),
            Language::English => format!("Disconnected (retrying in {secs} s)"),
            Language::Japanese => format!("切断 ({secs} 秒後に再試行)"),
            Language::ChineseSimplified => format!("已断开 ({secs} 秒后重试)"),
            Language::Spanish => format!("Desconectado (reintento en {secs} s)"),
            Language::German => format!("Getrennt (neuer Versuch in {secs} s)"),
        }
    }

    pub fn ai_reconnect(&self) -> &'static str {
        self.pick([
            "다시 연결",
            "Reconnect",
            "再接続",
            "重新连接",
            "Reconectar",
            "Neu verbinden",
        ])
    }

    pub fn ai_install_script_model(&self) -> &'static str {
        self.pick([
            "로컬 스크립트 모델 설치…",
            "Install the local script model…",
            "ローカルのスクリプトモデルをインストール…",
            "安装本地脚本模型…",
            "Instalar el modelo local de scripts…",
            "Lokales Skriptmodell installieren…",
        ])
    }

    pub fn ai_preparing_script_model(&self) -> &'static str {
        self.pick([
            "로컬 스크립트 모델 준비 중…",
            "Getting the local script model ready…",
            "ローカルのスクリプトモデルを準備中…",
            "正在准备本地脚本模型…",
            "Preparando el modelo local de scripts…",
            "Lokales Skriptmodell wird vorbereitet…",
        ])
    }

    pub fn ai_preview_sent(&self) -> &'static str {
        self.pick([
            "보낼 내용 미리보기",
            "Preview what is sent",
            "送信内容のプレビュー",
            "预览发送内容",
            "Ver lo que se envía",
            "Vorschau des Gesendeten",
        ])
    }

    pub fn ai_try_again(&self) -> &'static str {
        self.pick([
            "다시 시도",
            "Try again",
            "再試行",
            "重试",
            "Reintentar",
            "Erneut versuchen",
        ])
    }

    pub fn common_cancel(&self) -> &'static str {
        self.pick([
            "취소",
            "Cancel",
            "キャンセル",
            "取消",
            "Cancelar",
            "Abbrechen",
        ])
    }

    pub fn describe_image(&self) -> &'static str {
        self.pick([
            "이미지 설명",
            "Describe image",
            "画像を説明",
            "描述图片",
            "Describir imagen",
            "Bild beschreiben",
        ])
    }

    pub fn describe_again(&self) -> &'static str {
        self.pick([
            "다시 설명 받기",
            "Describe again",
            "もう一度説明",
            "重新描述",
            "Describir de nuevo",
            "Erneut beschreiben",
        ])
    }

    pub fn describe_answer(&self) -> &'static str {
        self.pick([
            "AI 설명",
            "AI description",
            "AI による説明",
            "AI 描述",
            "Descripción de la IA",
            "KI-Beschreibung",
        ])
    }

    pub fn describe_preparing(&self) -> &'static str {
        self.pick([
            "로컬 이미지 이해 모델을 준비하는 중…",
            "Preparing the local image model…",
            "ローカルの画像モデルを準備中…",
            "正在准备本地图像模型…",
            "Preparando el modelo local de imágenes…",
            "Lokales Bildmodell wird vorbereitet…",
        ])
    }

    pub fn describe_reading(&self) -> &'static str {
        self.pick([
            "이미지를 읽는 중…",
            "Reading the image…",
            "画像を読み取り中…",
            "正在读取图片…",
            "Leyendo la imagen…",
            "Bild wird gelesen…",
        ])
    }

    pub fn describe_install(&self) -> &'static str {
        self.pick([
            "이미지 이해 설치…",
            "Install image understanding…",
            "画像理解をインストール…",
            "安装图像理解…",
            "Instalar comprensión de imágenes…",
            "Bildverständnis installieren…",
        ])
    }

    pub fn needle3_auto_conflict_check(&self) -> &'static str {
        self.pick([
            "복사/이동 충돌 시 자동 분석",
            "Analyze copy/move conflicts automatically",
            "コピー/移動の競合を自動で分析",
            "复制/移动冲突时自动分析",
            "Analizar conflictos de copia/movimiento automáticamente",
            "Kopier-/Verschiebekonflikte automatisch analysieren",
        ])
    }

    /// Conflict-window button that keeps the file winning by the chosen date.
    pub fn conflict_auto_resolve_button(&self) -> &'static str {
        self.pick([
            "알아서 하기",
            "Resolve for me",
            "おまかせ",
            "交给我处理",
            "Resolver por mí",
            "Für mich entscheiden",
        ])
    }

    /// What the button does. It covers every item still waiting, and it does
    /// not look at the choice on each row. The loser is moved into
    /// `.conflicts`, not deleted.
    pub fn conflict_auto_resolve_hint(&self) -> &'static str {
        self.pick([
            "행별 선택과 관계없이 남은 항목 전부에 적용합니다. 설정한 기준으로 이기는 파일을 남기고, 진 파일은 지우지 않고 .conflicts 폴더로 옮깁니다.",
            "Applies to every remaining item, regardless of the choice on each row. Keeps the file that wins by the criterion you set, and moves the other into the .conflicts folder instead of deleting it.",
            "行ごとの選択にかかわらず、残っている項目すべてに適用します。設定した基準で残すファイルを決め、外れたファイルは削除せず .conflicts フォルダーへ移します。",
            "不论各行如何选择，都会应用到剩余的全部项目。按您设定的标准保留胜出的文件。落选的文件不会删除，而是移到 .conflicts 文件夹。",
            "Se aplica a todos los elementos que quedan, sin tener en cuenta la elección de cada fila. Conserva el archivo que gana según el criterio elegido y mueve el otro a la carpeta .conflicts, sin borrarlo.",
            "Gilt für alle verbleibenden Einträge, unabhängig von der Auswahl in jeder Zeile. Behält die Datei, die nach dem gewählten Kriterium gewinnt, und verschiebt die andere in den Ordner .conflicts, statt sie zu löschen.",
        ])
    }

    /// How many losing files were moved into `.conflicts`.
    pub fn conflict_auto_moved_notice(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("{n}개를 .conflicts로 옮겼어요"),
            Language::English => format!("Moved {n} file(s) into .conflicts"),
            Language::Japanese => format!("{n}件を .conflicts へ移しました"),
            Language::ChineseSimplified => format!("已将 {n} 个移到 .conflicts"),
            Language::Spanish => format!("Se movieron {n} archivo(s) a .conflicts"),
            Language::German => format!("{n} Datei(en) nach .conflicts verschoben"),
        }
    }

    /// How many conflicts were skipped because the two files have the same contents.
    pub fn conflict_auto_skipped_same(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("내용이 같아서 {n}개는 건너뛰었어요"),
            Language::English => format!("Skipped {n} because the contents are the same"),
            Language::Japanese => format!("内容が同じなので {n}件は飛ばしました"),
            Language::ChineseSimplified => format!("内容相同，已跳过 {n} 个"),
            Language::Spanish => format!("Se omitieron {n} porque el contenido es el mismo"),
            Language::German => format!("{n} übersprungen, weil der Inhalt gleich ist"),
        }
    }

    /// How many pairs were both kept: same date, different contents.
    pub fn conflict_auto_kept_both(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("날짜는 같은데 내용이 달라 {n}개는 둘 다 남겼어요"),
            Language::English => {
                format!("Kept both for {n}: the dates match, but the contents differ")
            }
            Language::Japanese => {
                format!("日付は同じで内容が違うため、{n}件は両方残しました")
            }
            Language::ChineseSimplified => format!("日期相同但内容不同，{n} 个都保留了"),
            Language::Spanish => {
                format!("Se conservaron ambos en {n}: la fecha coincide, pero el contenido no")
            }
            Language::German => {
                format!("Bei {n} beide behalten: das Datum ist gleich, der Inhalt nicht")
            }
        }
    }

    /// How many files were compared by modified time because the created time was unreadable.
    pub fn conflict_auto_created_fallback(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("만든 날짜를 읽지 못해 {n}개는 수정 날짜로 대신했어요"),
            Language::English => {
                format!("Used the modified date for {n} because the created date could not be read")
            }
            Language::Japanese => format!("作成日を読めなかった {n}件は更新日で比べました"),
            Language::ChineseSimplified => format!("有 {n} 个读不到创建日期，已改用修改日期"),
            Language::Spanish => {
                format!("En {n} no se pudo leer la fecha de creación y se usó la de modificación")
            }
            Language::German => format!(
                "Bei {n} ließ sich das Erstelldatum nicht lesen, daher wurde das Änderungsdatum verwendet"
            ),
        }
    }

    /// Opens the `.conflicts` folder the losing files were moved into.
    pub fn conflict_open_conflicts_folder(&self) -> &'static str {
        self.pick([
            ".conflicts 폴더 열기",
            "Open .conflicts folder",
            ".conflicts フォルダーを開く",
            "打开 .conflicts 文件夹",
            "Abrir carpeta .conflicts",
            "Ordner .conflicts öffnen",
        ])
    }

    /// Opens every `.conflicts` folder from the last pass.
    pub fn conflict_open_all_conflicts_folders(&self) -> &'static str {
        self.pick([
            "모든 .conflicts 폴더 열기",
            "Open all .conflicts folders",
            "すべての .conflicts フォルダーを開く",
            "打开全部 .conflicts 文件夹",
            "Abrir todas las carpetas .conflicts",
            "Alle .conflicts-Ordner öffnen",
        ])
    }

    /// How many folders received a parked file.
    pub fn conflict_park_folders(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("보관 폴더 {n}곳"),
            Language::English => format!("{n} park folders"),
            Language::Japanese => format!("保管フォルダー {n} か所"),
            Language::ChineseSimplified => format!("存放文件夹 {n} 处"),
            Language::Spanish => format!("{n} carpetas de resguardo"),
            Language::German => format!("{n} Ablageordner"),
        }
    }

    /// The existing file could not be moved into `.conflicts`, so it stayed.
    pub fn conflict_park_failed(&self) -> String {
        self.pick([
            "기존 파일을 .conflicts에 보관하지 못해 바꾸지 않았습니다",
            "Did not replace because the existing file could not be parked in .conflicts",
            "既存のファイルを .conflicts に保管できなかったため置き換えませんでした",
            "未能将现有文件存入 .conflicts，因此没有替换",
            "No se reemplazó porque el archivo existente no se pudo guardar en .conflicts",
            "Nicht ersetzt, weil die vorhandene Datei nicht in .conflicts abgelegt werden konnte",
        ])
        .to_string()
    }

    /// Undoes the last “resolve for me” pass.
    pub fn conflict_undo_last(&self) -> &'static str {
        self.pick([
            "이전 충돌 정리 취소",
            "Undo last conflict cleanup",
            "直前の競合整理を取り消す",
            "撤销上次冲突整理",
            "Deshacer la última limpieza de conflictos",
            "Letzte Konfliktbereinigung rückgängig machen",
        ])
    }

    /// How many files the undo put back.
    pub fn conflict_undo_done(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("{n}개를 원래 자리로 되돌렸어요"),
            Language::English => format!("Put {n} file(s) back"),
            Language::Japanese => format!("{n}件を元の場所に戻しました"),
            Language::ChineseSimplified => format!("已将 {n} 个放回原处"),
            Language::Spanish => format!("Se devolvieron {n} archivo(s) a su sitio"),
            Language::German => format!("{n} Datei(en) zurück an den ursprünglichen Ort gelegt"),
        }
    }

    /// Settings label for [`crate::config::ConflictCriterion`].
    pub fn setting_conflict_criterion_label(&self) -> &'static str {
        self.pick([
            "알아서 하기 기준",
            "Criterion for Resolve for me",
            "おまかせの基準",
            "“交给我处理”的标准",
            "Criterio de Resolver por mí",
            "Kriterium für „Für mich entscheiden“",
        ])
    }

    /// [`crate::config::ConflictCriterion::Modified`].
    pub fn setting_conflict_criterion_modified(&self) -> &'static str {
        self.pick([
            "수정 날짜가 최신인 쪽",
            "The one with the newer modified date",
            "更新日が新しいほう",
            "修改日期较新的一方",
            "La fecha de modificación más reciente",
            "Das neuere Änderungsdatum",
        ])
    }

    /// [`crate::config::ConflictCriterion::Created`].
    pub fn setting_conflict_criterion_created(&self) -> &'static str {
        self.pick([
            "만든 날짜가 최신인 쪽",
            "The one with the newer created date",
            "作成日が新しいほう",
            "创建日期较新的一方",
            "La fecha de creación más reciente",
            "Das neuere Erstelldatum",
        ])
    }

    /// Created dates can change on copy and some file systems cannot read them.
    pub fn setting_conflict_criterion_help(&self) -> &'static str {
        self.pick([
            "만든 날짜는 복사하면 바뀔 수 있고, 일부 파일 시스템에서는 읽지 못할 수 있어요.",
            "A created date can change when a file is copied, and some file systems cannot read it.",
            "作成日はコピーすると変わることがあり、一部のファイルシステムでは読めないことがあります。",
            "创建日期在复制后可能改变，而且有些文件系统读不到。",
            "La fecha de creación puede cambiar al copiar, y algunos sistemas de archivos no pueden leerla.",
            "Das Erstelldatum kann sich beim Kopieren ändern, und manche Dateisysteme können es nicht lesen.",
        ])
    }

    pub fn needle3_local_features(&self) -> &'static str {
        self.pick([
            "로컬 AI 기능 설치",
            "Local AI features",
            "ローカル AI 機能",
            "本地 AI 功能",
            "Funciones de IA locales",
            "Lokale KI-Funktionen",
        ])
    }

    pub fn dlg_new_folder(&self) -> &'static str {
        self.pick([
            "새 폴더",
            "New folder",
            "新しいフォルダー",
            "新建文件夹",
            "Nueva carpeta",
            "Neuer Ordner",
        ])
    }

    pub fn dlg_new_file(&self) -> &'static str {
        self.pick([
            "새 텍스트 파일",
            "New text file",
            "新しいテキストファイル",
            "新建文本文件",
            "Nuevo archivo de texto",
            "Neue Textdatei",
        ])
    }

    pub fn dlg_rename(&self) -> &'static str {
        self.pick([
            "이름 바꾸기",
            "Rename",
            "名前を変更",
            "重命名",
            "Cambiar nombre",
            "Umbenennen",
        ])
    }

    pub fn dlg_delete(&self) -> &'static str {
        self.pick([
            "파일 삭제",
            "Delete File",
            "ファイルの削除",
            "删除文件",
            "Eliminar archivo",
            "Datei löschen",
        ])
    }

    /// The confirm button on the trash-restore question. The file-delete
    /// dialogs use [`Self::dlg_trash_go`] and [`Self::dlg_permanent_go`].
    pub fn dlg_delete_button(&self) -> &'static str {
        self.pick(["예", "Yes", "はい", "是", "Sí", "Ja"])
    }

    pub fn dlg_trash_title(&self) -> &'static str {
        self.pick([
            "휴지통으로 보낼까요?",
            "Send to the trash?",
            "ごみ箱に移動しますか?",
            "移动到回收站吗?",
            "¿Enviar a la papelera?",
            "In den Papierkorb verschieben?",
        ])
    }

    pub fn dlg_trash_go(&self) -> &'static str {
        self.pick([
            "휴지통으로 보내기",
            "Send to trash",
            "ごみ箱へ移動",
            "移动到回收站",
            "Enviar a la papelera",
            "In den Papierkorb",
        ])
    }

    /// KDE names this move, and puts it on the right of Cancel.
    pub fn dlg_trash_go_kde(&self) -> &'static str {
        self.pick([
            "휴지통으로 이동",
            "Move to trash",
            "ごみ箱へ移動",
            "移动到回收站",
            "Mover a la papelera",
            "In den Papierkorb verschieben",
        ])
    }

    pub fn dlg_trash_hint(&self) -> &'static str {
        self.pick([
            "휴지통에서 복원하거나 Ctrl+Z로 되돌릴 수 있습니다",
            "Restore it from the trash, or press Ctrl+Z to undo",
            "ごみ箱から戻すか、Ctrl+Z で元に戻せます",
            "可以从回收站还原，或按 Ctrl+Z 撤销",
            "Se puede restaurar desde la papelera o deshacer con Ctrl+Z",
            "Aus dem Papierkorb wiederherstellen oder mit Strg+Z rückgängig machen",
        ])
    }

    pub fn dlg_permanent_title(&self) -> &'static str {
        self.pick([
            "영구 삭제할까요?",
            "Delete permanently?",
            "完全に削除しますか?",
            "永久删除吗?",
            "¿Eliminar de forma permanente?",
            "Endgültig löschen?",
        ])
    }

    pub fn dlg_permanent_go(&self) -> &'static str {
        self.pick([
            "영구 삭제",
            "Delete permanently",
            "完全に削除",
            "永久删除",
            "Eliminar permanentemente",
            "Endgültig löschen",
        ])
    }

    pub fn dlg_permanent_banner(&self) -> &'static str {
        self.pick([
            "되돌릴 수 없습니다. 휴지통에도 남지 않아 복구할 수 없습니다.",
            "This cannot be undone. Nothing is kept in the trash.",
            "元に戻せません。ごみ箱にも残らないので復元できません。",
            "无法撤销。回收站里也不会留下，不能恢复。",
            "No se puede deshacer. No queda en la papelera y no se puede recuperar.",
            "Das kann nicht rückgängig gemacht werden. Es bleibt auch nicht im Papierkorb.",
        ])
    }

    pub fn dlg_cancel(&self) -> &'static str {
        self.pick([
            "취소",
            "Cancel",
            "キャンセル",
            "取消",
            "Cancelar",
            "Abbrechen",
        ])
    }

    pub fn dlg_items_summary(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("{n}개 항목"),
            Language::English => format!("{n} items"),
            Language::Japanese => format!("{n} 件"),
            Language::ChineseSimplified => format!("{n} 项"),
            Language::Spanish => format!("{n} elementos"),
            Language::German => format!("{n} Elemente"),
        }
    }

    pub fn dlg_size_summary(&self, files: usize, total: &str) -> String {
        match self.lang {
            Language::Korean => format!("파일 {files}개 · 합계 {total}"),
            Language::English => format!("{files} files · {total} total"),
            Language::Japanese => format!("ファイル {files} 件 · 合計 {total}"),
            Language::ChineseSimplified => format!("文件 {files} 个 · 合计 {total}"),
            Language::Spanish => format!("{files} archivos · {total} en total"),
            Language::German => format!("{files} Dateien · zusammen {total}"),
        }
    }

    /// `name` is the first item that is not drawn, as in "외 2개 (invoice_oct.pdf 등)".
    pub fn dlg_more_items(&self, n: usize, name: &str) -> String {
        match self.lang {
            Language::Korean => format!("외 {n}개 ({name} 등)"),
            Language::English => format!("{n} more ({name})"),
            Language::Japanese => format!("ほか {n} 件 ({name} など)"),
            Language::ChineseSimplified => format!("另有 {n} 项（{name} 等）"),
            Language::Spanish => format!("{n} más ({name})"),
            Language::German => format!("{n} weitere ({name})"),
        }
    }

    /// The other button on the delete dialog.
    pub fn dlg_delete_no(&self) -> &'static str {
        self.pick(["아니요", "No", "いいえ", "否", "No", "Nein"])
    }

    pub fn trash_replace(&self) -> &'static str {
        self.pick([
            "바꾸기",
            "Replace",
            "置き換え",
            "替换",
            "Reemplazar",
            "Ersetzen",
        ])
    }

    pub fn trash_skip(&self) -> &'static str {
        self.pick([
            "건너뛰기",
            "Skip",
            "スキップ",
            "跳过",
            "Omitir",
            "Überspringen",
        ])
    }

    pub fn trash_replace_question(&self, name: &str) -> String {
        match self.lang {
            Language::Korean => format!(
                "{name}이(가) 이미 있습니다. 그 자리의 파일을 휴지통으로 보낸 뒤 복원하시겠습니까?"
            ),
            Language::English => format!(
                "{name} is already there. Move that file to the trash, then restore?"
            ),
            Language::Japanese => format!(
                "{name} は既にあります。そのファイルをごみ箱に移してから元に戻しますか?"
            ),
            Language::ChineseSimplified => {
                format!("{name} 已经存在。要将那个文件移到回收站后再还原吗?")
            }
            Language::Spanish => format!(
                "{name} ya está ahí. ¿Enviar ese archivo a la papelera y restaurar?"
            ),
            Language::German => format!(
                "{name} ist schon da. Diese Datei in den Papierkorb verschieben und dann wiederherstellen?"
            ),
        }
    }

    pub fn trash_replace_no_bin(&self, name: &str) -> String {
        match self.lang {
            Language::Korean => {
                format!("휴지통이 없습니다. {name}을(를) 영구적으로 삭제한 뒤 복원하시겠습니까?")
            }
            Language::English => {
                format!("There is no trash. Permanently delete {name}, then restore?")
            }
            Language::Japanese => {
                format!("ごみ箱がありません。{name} を完全に削除してから元に戻しますか?")
            }
            Language::ChineseSimplified => {
                format!("没有回收站。要永久删除 {name} 后再还原吗?")
            }
            Language::Spanish => {
                format!("No hay papelera. ¿Eliminar {name} de forma permanente y restaurar?")
            }
            Language::German => format!(
                "Es gibt keinen Papierkorb. {name} endgültig löschen und dann wiederherstellen?"
            ),
        }
    }

    pub fn dlg_create(&self) -> &'static str {
        self.pick(["만들기", "Create", "作成", "创建", "Crear", "Erstellen"])
    }

    pub fn dlg_save(&self) -> &'static str {
        self.pick(["저장", "Save", "保存", "保存", "Guardar", "Speichern"])
    }

    pub fn dlg_location(&self, dir: &str) -> String {
        match self.lang {
            Language::Korean => format!("위치: {dir}"),
            Language::English => format!("In {dir}"),
            Language::Japanese => format!("場所: {dir}"),
            Language::ChineseSimplified => format!("位置: {dir}"),
            Language::Spanish => format!("En {dir}"),
            Language::German => format!("In {dir}"),
        }
    }

    pub fn dlg_delete_question(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("항목 {n}개를 영구적으로 삭제하시겠습니까?"),
            Language::English => format!("Permanently delete {n} item(s)?"),
            Language::Japanese => format!("{n} 件を完全に削除しますか?"),
            Language::ChineseSimplified => format!("要永久删除 {n} 项吗?"),
            Language::Spanish => format!("¿Eliminar {n} elemento(s) de forma permanente?"),
            Language::German => format!("{n} Element(e) endgültig löschen?"),
        }
    }

    /// The volume has no trash. `to_trash` items will still go to the trash
    /// if the user confirms; `permanent` items will be removed for good.
    pub fn dlg_no_bin_question(&self, permanent: usize, to_trash: usize) -> String {
        match self.lang {
            Language::Korean if to_trash == 0 => format!(
                "선택한 {permanent}개 항목을 휴지통을 거치지 않고 지웁니다."
            ),
            Language::Korean => format!(
                "휴지통으로 보낼 수 없는 항목 {permanent}개는 영구적으로 삭제됩니다. 나머지 {to_trash}개는 휴지통으로 보냅니다. 계속하시겠습니까?"
            ),
            Language::English if to_trash == 0 => format!(
                "This deletes the selected {permanent} item(s) without using the trash."
            ),
            Language::English => format!(
                "{permanent} item(s) cannot go to the trash and will be permanently deleted. The other {to_trash} will go to the trash. Continue?"
            ),
            Language::Japanese if to_trash == 0 => format!(
                "選択した {permanent} 件をごみ箱を通さず削除します。"
            ),
            Language::Japanese => format!(
                "ごみ箱に移動できない {permanent} 件は完全に削除されます。残りの {to_trash} 件はごみ箱へ移動します。続けますか?"
            ),
            Language::ChineseSimplified if to_trash == 0 => format!(
                "将不经过回收站删除所选的 {permanent} 项。"
            ),
            Language::ChineseSimplified => format!(
                "有 {permanent} 项无法移动到回收站，将被永久删除。其余 {to_trash} 项会移动到回收站。要继续吗?"
            ),
            Language::Spanish if to_trash == 0 => format!(
                "Esto elimina los {permanent} elemento(s) seleccionados sin usar la papelera."
            ),
            Language::Spanish => format!(
                "{permanent} elemento(s) no pueden ir a la papelera y se eliminarán de forma permanente. Los otros {to_trash} irán a la papelera. ¿Continuar?"
            ),
            Language::German if to_trash == 0 => format!(
                "Dies löscht die ausgewählten {permanent} Element(e) ohne den Papierkorb."
            ),
            Language::German => format!(
                "{permanent} Element(e) können nicht in den Papierkorb und werden endgültig gelöscht. Die anderen {to_trash} kommen in den Papierkorb. Fortfahren?"
            ),
        }
    }

    pub fn status_created(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("만들었습니다: {path}"),
            Language::English => format!("Created {path}"),
            Language::Japanese => format!("作成しました: {path}"),
            Language::ChineseSimplified => format!("已创建: {path}"),
            Language::Spanish => format!("Creado: {path}"),
            Language::German => format!("Erstellt: {path}"),
        }
    }

    /// The tab that opened a delete dialog is gone, so nothing is deleted.
    pub fn status_delete_tab_missing(&self) -> &'static str {
        self.pick([
            "삭제를 연 탭이 없어서 아무것도 지우지 않았습니다",
            "Nothing was deleted because the tab that opened this dialog is gone",
            "削除を開いたタブがないため、何も削除しませんでした",
            "找不到打开删除的标签，因此未删除任何内容",
            "No se eliminó nada porque ya no está la pestaña que abrió este diálogo",
            "Nichts gelöscht: Der Tab, der diesen Dialog geöffnet hat, ist weg",
        ])
    }

    /// No target is left on disk. The dialog says this instead of asking to
    /// delete zero items, and confirm says it again instead of a zero count.
    pub fn delete_already_gone(&self) -> &'static str {
        self.pick([
            "이미 없어서 지우지 않았습니다",
            "Nothing was deleted because they are already gone",
            "すでにないため、削除しませんでした",
            "已经不存在，因此未删除",
            "No se eliminó nada porque ya no estaban",
            "Nichts gelöscht, weil sie schon weg waren",
        ])
    }

    /// Shown beside a path on the delete dialog that is no longer on disk.
    pub fn delete_already_missing(&self) -> &'static str {
        self.pick([
            "이미 없음",
            "already gone",
            "すでにありません",
            "已不存在",
            "ya no está",
            "schon weg",
        ])
    }

    /// Confirm deleted nothing because a refresh took every target off the
    /// list. Those files may still be on disk, so this is not "already gone".
    pub fn delete_no_longer_listed(&self) -> &'static str {
        self.pick([
            "목록에서 빠져서 지우지 않았습니다",
            "Nothing was deleted because they left the list",
            "一覧から外れたため、削除しませんでした",
            "已不在列表中，因此未删除",
            "No se eliminó nada porque ya no están en la lista",
            "Nichts gelöscht, weil sie nicht mehr in der Liste stehen",
        ])
    }

    /// The `… +N` line when the delete card draws only the first paths.
    /// `missing` is how many of the hidden tail are already gone. Zero keeps
    /// the plain count.
    pub fn delete_hidden_rest(&self, hidden: usize, missing: usize) -> String {
        if missing == 0 {
            return format!("… +{hidden}");
        }
        let note = match self.lang {
            Language::Korean => format!("이미 없음 {missing}"),
            Language::English => format!("{missing} already gone"),
            Language::Japanese => format!("すでにありません {missing}"),
            Language::ChineseSimplified => format!("已不存在 {missing}"),
            Language::Spanish => {
                if missing == 1 {
                    "1 ya no está".to_string()
                } else {
                    format!("{missing} ya no están")
                }
            }
            Language::German => format!("{missing} schon weg"),
        };
        format!("… +{hidden} ({note})")
    }

    /// The folder listing changed while a drag selection was in progress.
    /// The drag was cancelled and the selection put back.
    pub fn drag_cancelled_listing_changed(&self) -> String {
        self.pick([
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다",
            "The folder listing changed, so the drag selection was canceled",
            "フォルダーの一覧が変わったため、ドラッグ選択を取り消しました",
            "文件夹列表已变化，拖动选择已取消",
            "La lista de la carpeta cambió y se canceló la selección por arrastre",
            "Der Ordnerinhalt hat sich geändert, die Zieh-Auswahl wurde abgebrochen",
        ])
        .to_string()
    }

    pub fn status_deleted(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("{n}개를 영구 삭제했습니다"),
            Language::English => format!("Permanently deleted {n} items"),
            Language::Japanese => format!("{n} 件を完全に削除しました"),
            Language::ChineseSimplified => format!("已永久删除 {n} 项"),
            Language::Spanish => format!("{n} elementos eliminados permanentemente"),
            Language::German => format!("{n} Elemente endgültig gelöscht"),
        }
    }

    /// Every `delete_path` failed. This is not [`Self::status_deleted`] with zero.
    pub fn status_delete_failed(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("항목 {n}개를 지우지 못했습니다"),
            Language::English => format!("Could not delete {n} item(s)"),
            Language::Japanese => format!("{n} 件を削除できませんでした"),
            Language::ChineseSimplified => format!("未能删除 {n} 项"),
            Language::Spanish => format!("No se pudieron eliminar {n} elemento(s)"),
            Language::German => format!("{n} Element(e) konnten nicht gelöscht werden"),
        }
    }

    /// Some paths were deleted and some `delete_path` calls failed.
    pub fn status_delete_partial(&self, deleted: usize, failed: usize) -> String {
        match self.lang {
            Language::Korean => {
                format!("항목 {deleted}개를 삭제했고, {failed}개는 지우지 못했습니다")
            }
            Language::English => {
                format!("Deleted {deleted} item(s), could not delete {failed}")
            }
            Language::Japanese => {
                format!("{deleted} 件を削除し、{failed} 件は削除できませんでした")
            }
            Language::ChineseSimplified => {
                format!("已删除 {deleted} 项，未能删除 {failed} 项")
            }
            Language::Spanish => {
                format!("{deleted} elemento(s) eliminados, {failed} no se pudieron eliminar")
            }
            Language::German => {
                format!("{deleted} Element(e) gelöscht, {failed} konnten nicht gelöscht werden")
            }
        }
    }

    /// Confirm was for a file id that is no longer at the path, or the volume
    /// gave no id. The path was not deleted.
    pub fn status_delete_not_same(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => {
                format!("항목 {n}개는 같은 파일로 확인되지 않아 지우지 않았습니다")
            }
            Language::English => {
                format!("Left {n} item(s) because they were not confirmed as the same file")
            }
            Language::Japanese => {
                format!("{n} 件は同じファイルと確認できなかったため削除しませんでした")
            }
            Language::ChineseSimplified => {
                format!("{n} 项未能确认为同一文件，未删除")
            }
            Language::Spanish => {
                format!(
                    "{n} elemento(s) no se confirmaron como el mismo archivo y no se eliminaron"
                )
            }
            Language::German => format!(
                "{n} Element(e) wurden nicht als dieselbe Datei bestätigt und nicht gelöscht"
            ),
        }
    }

    pub fn status_trash_untracked(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => {
                format!("항목 {n}개는 휴지통에 갔지만 기록을 찾지 못해 되돌릴 수 없습니다")
            }
            Language::English => {
                format!("{n} item(s) went to the trash, but there is no record to undo")
            }
            Language::Japanese => {
                format!("{n} 件はごみ箱に移りましたが、記録が見つからず元に戻せません")
            }
            Language::ChineseSimplified => {
                format!("{n} 项已进入回收站，但找不到记录，无法撤销")
            }
            Language::Spanish => format!(
                "{n} elemento(s) fueron a la papelera, pero no hay un registro para deshacer"
            ),
            Language::German => format!(
                "{n} Element(e) sind im Papierkorb, aber ohne Eintrag nicht rückgängig zu machen"
            ),
        }
    }

    pub fn status_trashed(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("{n}개를 휴지통으로 보냈습니다 · Ctrl+Z로 되돌리기"),
            Language::English => format!("Sent {n} items to the trash · Ctrl+Z to undo"),
            Language::Japanese => format!("{n} 件をごみ箱に移動しました · Ctrl+Z で元に戻す"),
            Language::ChineseSimplified => format!("已将 {n} 项移动到回收站 · Ctrl+Z 撤销"),
            Language::Spanish => {
                format!("{n} elementos enviados a la papelera · Ctrl+Z para deshacer")
            }
            Language::German => {
                format!("{n} Elemente in den Papierkorb verschoben · Strg+Z zum Rückgängigmachen")
            }
        }
    }

    pub fn status_trash_failed(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("항목 {n}개를 휴지통으로 보내지 못했습니다"),
            Language::English => format!("Could not move {n} item(s) to the trash"),
            Language::Japanese => format!("{n} 件をごみ箱に移動できませんでした"),
            Language::ChineseSimplified => format!("未能将 {n} 项移动到回收站"),
            Language::Spanish => format!("No se pudieron enviar {n} elemento(s) a la papelera"),
            Language::German => {
                format!("{n} Element(e) konnten nicht in den Papierkorb verschoben werden")
            }
        }
    }

    pub fn status_trash_partial(&self, trashed: usize, failed: usize) -> String {
        match self.lang {
            Language::Korean => {
                format!("항목 {trashed}개를 휴지통으로 보냈고, {failed}개는 보내지 못했습니다")
            }
            Language::English => {
                format!("Moved {trashed} item(s) to the trash, could not move {failed}")
            }
            Language::Japanese => {
                format!("{trashed} 件をごみ箱に移動し、{failed} 件は移動できませんでした")
            }
            Language::ChineseSimplified => {
                format!("已将 {trashed} 项移动到回收站，未能移动 {failed} 项")
            }
            Language::Spanish => format!(
                "{trashed} elemento(s) enviados a la papelera, {failed} no se pudieron enviar"
            ),
            Language::German => format!(
                "{trashed} Element(e) in den Papierkorb verschoben, {failed} nicht verschoben"
            ),
        }
    }

    pub fn status_restore_failed(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("항목 {n}개를 되돌리지 못했습니다"),
            Language::English => format!("Could not restore {n} item(s)"),
            Language::Japanese => format!("{n} 件を元に戻せませんでした"),
            Language::ChineseSimplified => format!("未能还原 {n} 项"),
            Language::Spanish => format!("No se pudieron restaurar {n} elemento(s)"),
            Language::German => format!("{n} Element(e) konnten nicht wiederhergestellt werden"),
        }
    }

    pub fn status_restored(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("항목 {n}개를 원래 자리로 되돌렸습니다"),
            Language::English => format!("Restored {n} item(s)"),
            Language::Japanese => format!("{n} 件を元の場所に戻しました"),
            Language::ChineseSimplified => format!("已将 {n} 项还原到原位置"),
            Language::Spanish => format!("{n} elemento(s) restaurados"),
            Language::German => format!("{n} Element(e) wiederhergestellt"),
        }
    }

    /// Some copies came back and some were already gone. Both counts are named.
    pub fn status_restored_some_gone(&self, restored: usize, gone: usize) -> String {
        match self.lang {
            Language::Korean => {
                format!("항목 {restored}개를 원래 자리로 되돌렸고, {gone}개는 이미 없었습니다")
            }
            Language::English => {
                format!("Restored {restored} item(s), {gone} were already gone")
            }
            Language::Japanese => {
                format!("{restored} 件を元の場所に戻し、{gone} 件はすでにありませんでした")
            }
            Language::ChineseSimplified => {
                format!("已将 {restored} 项还原到原位置，{gone} 项已经不存在")
            }
            Language::Spanish => {
                format!("{restored} elemento(s) restaurados, {gone} ya no estaban")
            }
            Language::German => {
                format!("{restored} Element(e) wiederhergestellt, {gone} waren schon weg")
            }
        }
    }

    /// Nothing came back. Some copies failed and some were already gone.
    pub fn status_restore_failed_some_gone(&self, failed: usize, gone: usize) -> String {
        match self.lang {
            Language::Korean => {
                format!("항목 {failed}개를 되돌리지 못했고, {gone}개는 이미 없었습니다")
            }
            Language::English => {
                format!("Could not restore {failed} item(s), {gone} were already gone")
            }
            Language::Japanese => {
                format!("{failed} 件を元に戻せませんでした。{gone} 件はすでにありませんでした")
            }
            Language::ChineseSimplified => {
                format!("未能还原 {failed} 项，{gone} 项已经不存在")
            }
            Language::Spanish => {
                format!("{failed} no se pudieron restaurar, {gone} ya no estaban")
            }
            Language::German => format!(
                "{failed} Element(e) konnten nicht wiederhergestellt werden, {gone} waren schon weg"
            ),
        }
    }

    /// Some copies came back, some failed, and some were already gone.
    pub fn status_restored_failed_some_gone(
        &self,
        restored: usize,
        failed: usize,
        gone: usize,
    ) -> String {
        match self.lang {
            Language::Korean => format!(
                "항목 {restored}개를 원래 자리로 되돌렸고, {failed}개는 되돌리지 못했으며, {gone}개는 이미 없었습니다"
            ),
            Language::English => format!(
                "Restored {restored} item(s), could not restore {failed}, {gone} were already gone"
            ),
            Language::Japanese => format!(
                "{restored} 件を元の場所に戻し、{failed} 件は戻せませんでした。{gone} 件はすでにありませんでした"
            ),
            Language::ChineseSimplified => format!(
                "已将 {restored} 项还原到原位置，未能还原 {failed} 项，{gone} 项已经不存在"
            ),
            Language::Spanish => format!(
                "{restored} elemento(s) restaurados, {failed} no se pudieron restaurar, {gone} ya no estaban"
            ),
            Language::German => format!(
                "{restored} Element(e) wiederhergestellt, {failed} konnten nicht wiederhergestellt werden, {gone} waren schon weg"
            ),
        }
    }

    /// Every item in the batch was already gone. This is not a restore count.
    pub fn status_restore_already_gone(&self) -> &'static str {
        self.pick([
            "이미 없어서 되돌리지 않았습니다",
            "Nothing was restored because they are already gone",
            "すでにないため、元に戻しませんでした",
            "已经不存在，因此未还原",
            "No se restauró nada porque ya no estaban",
            "Nichts wiederhergestellt, weil sie schon weg waren",
        ])
    }

    pub fn status_nothing_to_undo(&self) -> &'static str {
        self.pick([
            "되돌릴 휴지통 항목, 이름 바꾸기, 정리가 없습니다",
            "Nothing to undo in the trash, renames, or organize",
            "元に戻すごみ箱の項目、名前の変更、整理がありません",
            "没有可撤销的回收站项目、重命名或整理",
            "No hay nada que deshacer en la papelera, los cambios de nombre o la organización",
            "Nichts zum Rückgängigmachen im Papierkorb, bei Umbenennungen oder beim Aufräumen",
        ])
    }

    /// Undo found the original name taken and is asking replace, skip, or cancel.
    pub fn status_restore_blocked(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!(
                "원래 자리에 같은 이름이 {n}개 있습니다. 바꾸기, 건너뛰기, 취소를 고르세요."
            ),
            Language::English => format!(
                "{n} item(s) already had that name. Choose Replace, Skip, or Cancel."
            ),
            Language::Japanese => format!(
                "元の場所に同じ名前が {n} 件あります。置き換え、スキップ、キャンセルから選んでください。"
            ),
            Language::ChineseSimplified => format!(
                "原位置已有 {n} 个同名项。请选择替换、跳过或取消。"
            ),
            Language::Spanish => format!(
                "{n} elemento(s) ya tenían ese nombre. Elija Reemplazar, Omitir o Cancelar."
            ),
            Language::German => format!(
                "{n} Element(e) hatten den Namen schon. Ersetzen, Überspringen oder Abbrechen wählen."
            ),
        }
    }

    /// Scan overwrites that apply left in place because they were outside the pin.
    ///
    /// Used when other rows in the same pass did run, so the count sits beside
    /// the count of rows that were applied.
    pub fn status_conflicts_outside_pin(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("폴더 밖이라 덮어쓰지 않은 항목 {n}건"),
            Language::English => format!(
                "Left {n} overwrite(s) unchanged because they are outside this window's folder, or the folder changed"
            ),
            Language::Japanese => format!(
                "フォルダーの外、またはフォルダーが変わったため上書きしなかった項目 {n} 件"
            ),
            Language::ChineseSimplified => {
                format!("因在此窗口文件夹外或文件夹已改变而未覆盖 {n} 项")
            }
            Language::Spanish => format!(
                "{n} sobrescritura(s) sin cambiar porque están fuera de la carpeta de esta ventana, o la carpeta cambió"
            ),
            Language::German => format!(
                "{n} Überschreibung(en) unverändert gelassen, weil sie außerhalb des Ordners dieses Fensters liegen oder der Ordner sich geändert hat"
            ),
        }
    }

    /// Scan overwrites left in place because a link sits on the path.
    ///
    /// The link is not followed. The count is separate from
    /// [`Self::status_conflicts_outside_pin`].
    pub fn status_conflicts_through_link(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("링크를 거친 경로라 덮어쓰지 않은 항목 {n}건"),
            Language::English => {
                format!("Left {n} overwrite(s) unchanged because the path goes through a link")
            }
            Language::Japanese => {
                format!("リンクを経由する経路のため上書きしなかった項目 {n} 件")
            }
            Language::ChineseSimplified => format!("因路径经过链接而未覆盖 {n} 项"),
            Language::Spanish => {
                format!("{n} sobrescritura(s) sin cambiar porque la ruta pasa por un enlace")
            }
            Language::German => format!(
                "{n} Überschreibung(en) unverändert gelassen, weil der Pfad über einen Link führt"
            ),
        }
    }

    /// Conflict apply finished, and every chosen action ran.
    pub fn status_conflicts_resolved(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("✅ {n}건의 파일 이름 충돌을 처리했습니다."),
            Language::English => format!("✅ Resolved {n} file conflicts."),
            Language::Japanese => format!("✅ {n} 件のファイル名の衝突を処理しました。"),
            Language::ChineseSimplified => format!("✅ 已处理 {n} 个文件名冲突。"),
            Language::Spanish => format!("✅ Se resolvieron {n} conflicto(s) de nombre."),
            Language::German => format!("✅ {n} Namenskonflikt(e) wurden verarbeitet."),
        }
    }

    /// Some conflict actions ran and some paths could not be finished.
    pub fn status_conflicts_partial(&self, n: usize, names: &str) -> String {
        match self.lang {
            Language::Korean => {
                format!("⚠ {n}건의 충돌을 처리했습니다. 처리하지 못한 파일: {names}")
            }
            Language::English => {
                format!("⚠ Resolved {n} file conflicts. Could not finish: {names}")
            }
            Language::Japanese => {
                format!("⚠ {n} 件の衝突を処理しました。処理できなかったファイル: {names}")
            }
            Language::ChineseSimplified => {
                format!("⚠ 已处理 {n} 个冲突。未能完成的文件: {names}")
            }
            Language::Spanish => {
                format!("⚠ Se resolvieron {n} conflicto(s). No se pudo terminar: {names}")
            }
            Language::German => {
                format!("⚠ {n} Konflikt(e) verarbeitet. Nicht abgeschlossen: {names}")
            }
        }
    }

    /// Paths that changed while the conflict dialog was open, so apply skipped them.
    pub fn status_conflicts_changed(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("바뀌어서 건너뛴 항목 {n}개"),
            Language::English => format!("Skipped {n} item(s) that changed"),
            Language::Japanese => format!("変わったためスキップした項目 {n} 件"),
            Language::ChineseSimplified => format!("因已改变而跳过 {n} 项"),
            Language::Spanish => format!("{n} elemento(s) omitidos porque cambiaron"),
            Language::German => {
                format!("{n} Element(e) übersprungen, weil sie sich geändert haben")
            }
        }
    }

    /// A copy left beside a link that could not be replaced or restored.
    pub fn status_link_copy_kept(&self, staged: &str, link: &str, target: &str) -> String {
        match self.lang {
            Language::Korean => format!(
                "링크 {link}를 바꾸지 못했습니다. 복사본은 {staged}에 남겨 두었고, 원래 대상은 {target}입니다."
            ),
            Language::English => format!(
                "Could not replace link {link}. The copy was left at {staged}. It pointed at {target}."
            ),
            Language::Japanese => format!(
                "リンク {link} を置き換えられませんでした。コピーは {staged} に残しました。元の対象は {target} です。"
            ),
            Language::ChineseSimplified => {
                format!("未能替换链接 {link}。副本留在 {staged}，原目标是 {target}。")
            }
            Language::Spanish => format!(
                "No se pudo sustituir el enlace {link}. La copia quedó en {staged}. Apuntaba a {target}."
            ),
            Language::German => format!(
                "Der Link {link} konnte nicht ersetzt werden. Die Kopie bleibt unter {staged}. Das Ziel war {target}."
            ),
        }
    }

    /// The temporary copy vanished, so the link was not replaced.
    pub fn status_link_copy_lost(&self, link: &str) -> String {
        match self.lang {
            Language::Korean => format!(
                "링크 {link}로 복사를 끝내지 못했습니다. 임시 복사본이 사라져 링크는 그대로 두었습니다."
            ),
            Language::English => format!(
                "Could not finish copying onto link {link}. The temporary copy disappeared, so the link was left unchanged."
            ),
            Language::Japanese => format!(
                "リンク {link} へのコピーを完了できませんでした。一時コピーが消えたため、リンクはそのままです。"
            ),
            Language::ChineseSimplified => {
                format!("未能完成向链接 {link} 的复制。临时副本已消失，链接保持原样。")
            }
            Language::Spanish => format!(
                "No se pudo terminar la copia sobre el enlace {link}. La copia temporal desapareció, así que el enlace sigue igual."
            ),
            Language::German => format!(
                "Das Kopieren auf den Link {link} konnte nicht abgeschlossen werden. Die temporäre Kopie ist verschwunden, der Link bleibt unverändert."
            ),
        }
    }

    /// Temps from a link copy put back, or moved aside because the name was taken.
    pub fn status_link_copy_reclaimed(&self, report: &crate::fs_engine::LinkCopyReclaim) -> String {
        let restored = report.restored.join(", ");
        let aside = report
            .aside
            .iter()
            .map(|(intended, name)| format!("{intended} → {name}"))
            .collect::<Vec<_>>()
            .join(", ");
        let base = match (report.restored.is_empty(), report.aside.is_empty()) {
            (true, true) => String::new(),
            (false, true) => match self.lang {
                Language::Korean => {
                    format!("임시 복사본을 원래 이름으로 되돌렸습니다: {restored}")
                }
                Language::English => {
                    format!("Restored a temporary copy to its original name: {restored}")
                }
                Language::Japanese => {
                    format!("一時コピーを元の名前に戻しました: {restored}")
                }
                Language::ChineseSimplified => format!("已将临时副本恢复为原名: {restored}"),
                Language::Spanish => {
                    format!("Se restauró una copia temporal a su nombre original: {restored}")
                }
                Language::German => format!(
                    "Eine temporäre Kopie wurde unter den ursprünglichen Namen zurückgesetzt: {restored}"
                ),
            },
            (true, false) => match self.lang {
                Language::Korean => {
                    format!("원래 이름이 이미 있어 임시 복사본을 옆으로 옮겼습니다: {aside}")
                }
                Language::English => format!(
                    "The original name is in use, so a temporary copy was moved aside: {aside}"
                ),
                Language::Japanese => {
                    format!("元の名前が使われているため、一時コピーを脇へ移しました: {aside}")
                }
                Language::ChineseSimplified => {
                    format!("原名已被占用，临时副本已挪到一旁: {aside}")
                }
                Language::Spanish => format!(
                    "El nombre original está en uso, así que la copia temporal se apartó: {aside}"
                ),
                Language::German => format!(
                    "Der ursprüngliche Name ist belegt, daher wurde eine temporäre Kopie beiseitegelegt: {aside}"
                ),
            },
            _ => match self.lang {
                Language::Korean => format!(
                    "임시 복사본을 원래 이름으로 되돌렸습니다: {restored}. 원래 이름이 이미 있어 옆으로 옮겼습니다: {aside}"
                ),
                Language::English => format!(
                    "Restored a temporary copy to its original name: {restored}. The original name is in use, so a temporary copy was moved aside: {aside}"
                ),
                Language::Japanese => format!(
                    "一時コピーを元の名前に戻しました: {restored}. 元の名前が使われているため、脇へ移しました: {aside}"
                ),
                Language::ChineseSimplified => format!(
                    "已将临时副本恢复为原名: {restored}。原名已被占用，已挪到一旁: {aside}"
                ),
                Language::Spanish => format!(
                    "Se restauró una copia temporal a su nombre original: {restored}. El nombre original está en uso, así que se apartó: {aside}"
                ),
                Language::German => format!(
                    "Eine temporäre Kopie wurde unter den ursprünglichen Namen zurückgesetzt: {restored}. Der ursprüngliche Name ist belegt, daher wurde sie beiseitegelegt: {aside}"
                ),
            },
        };
        let mut text = base;
        if !report.failed.is_empty() {
            let failed = report.failed.join(", ");
            let fail = match self.lang {
                Language::Korean => format!("임시 복사본을 옮기지 못했습니다: {failed}"),
                Language::English => format!("Could not move a temporary copy: {failed}"),
                Language::Japanese => format!("一時コピーを移せませんでした: {failed}"),
                Language::ChineseSimplified => format!("未能移走临时副本: {failed}"),
                Language::Spanish => format!("No se pudo mover una copia temporal: {failed}"),
                Language::German => {
                    format!("Eine temporäre Kopie konnte nicht verschoben werden: {failed}")
                }
            };
            text = if text.is_empty() {
                fail
            } else {
                format!("{text} {fail}")
            };
        }
        if !report.legacy.is_empty() {
            let names = report.legacy.join(", ");
            let note = match self.lang {
                Language::Korean => {
                    format!("예전 임시 이름처럼 보여 그대로 두었습니다: {names}")
                }
                Language::English => {
                    format!("Left a file that looks like an older temporary name: {names}")
                }
                Language::Japanese => {
                    format!("古い一時名に見えるファイルはそのままにしました: {names}")
                }
                Language::ChineseSimplified => {
                    format!("有文件看起来像旧的临时名，已保持原样: {names}")
                }
                Language::Spanish => {
                    format!("Se dejó un archivo que parece un nombre temporal antiguo: {names}")
                }
                Language::German => format!(
                    "Eine Datei, die wie ein älterer temporärer Name aussieht, blieb liegen: {names}"
                ),
            };
            text = if text.is_empty() {
                note
            } else {
                format!("{text} {note}")
            };
        }
        text
    }

    /// Overwrites skipped because the volume gave no file id to recheck.
    /// FAT, exFAT, and some network volumes are in this set. The files were
    /// not reported as changed.
    pub fn status_conflicts_unidentified(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("파일 ID를 확인할 수 없어 건너뛴 항목 {n}개"),
            Language::English => {
                format!("Skipped {n} item(s) whose file id could not be confirmed")
            }
            Language::Japanese => {
                format!("ファイル ID を確認できないためスキップした項目 {n} 件")
            }
            Language::ChineseSimplified => format!("因无法确认文件 ID 而跳过 {n} 项"),
            Language::Spanish => {
                format!("{n} elemento(s) omitidos porque no se pudo confirmar el id de archivo")
            }
            Language::German => format!(
                "{n} Element(e) übersprungen, weil die Datei-ID nicht bestätigt werden konnte"
            ),
        }
    }

    /// Why the rename dialog cannot use the name typed.
    pub fn rename_error(&self, e: &crate::fs_engine::RenameError) -> String {
        use crate::fs_engine::RenameError as E;
        let text = match e {
            E::EmptyName => [
                "새 이름을 입력하세요.",
                "Type a new name.",
                "新しい名前を入力してください。",
                "请输入新名称。",
                "Escribe un nombre nuevo.",
                "Geben Sie einen neuen Namen ein.",
            ],
            E::DotName => [
                "'.'이나 '..'은 이름으로 쓸 수 없습니다.",
                "'.' and '..' cannot be used as a name.",
                "「.」や「..」は名前に使えません。",
                "不能使用“.”或“..”作为名称。",
                "'.' y '..' no se pueden usar como nombre.",
                "„.“ und „..“ sind als Name nicht erlaubt.",
            ],
            E::HasSeparator => [
                "이름에 / 나 \\ 를 넣을 수 없습니다.",
                "A name cannot contain / or \\.",
                "名前に / や \\ は使えません。",
                "名称不能包含 / 或 \\。",
                "Un nombre no puede contener / ni \\.",
                "Ein Name darf weder / noch \\ enthalten.",
            ],
            E::Exists => [
                "같은 이름의 항목이 이미 있습니다. 덮어쓰지 않습니다.",
                "An item with this name already exists. It is not overwritten.",
                "同じ名前の項目がすでにあります。上書きはしません。",
                "已存在同名项目，不会覆盖。",
                "Ya existe un elemento con ese nombre. No se sobrescribe.",
                "Ein Element mit diesem Namen existiert bereits. Es wird nicht überschrieben.",
            ],
            E::Failed(msg) => {
                let lead = self.pick([
                    "이름을 바꾸지 못했습니다",
                    "Could not rename",
                    "名前を変更できませんでした",
                    "无法重命名",
                    "No se pudo cambiar el nombre",
                    "Umbenennen fehlgeschlagen",
                ]);
                return format!("{lead}: {msg}");
            }
        };
        self.pick(text).to_string()
    }

    pub fn common_close(&self) -> &'static str {
        self.pick(["닫기", "Close", "閉じる", "关闭", "Cerrar", "Schließen"])
    }

    pub fn tool_checksums(&self) -> &'static str {
        self.pick([
            "체크섬 (SHA-256 · MD5)",
            "Checksums (SHA-256 · MD5)",
            "チェックサム (SHA-256 · MD5)",
            "校验和 (SHA-256 · MD5)",
            "Sumas de verificación (SHA-256 · MD5)",
            "Prüfsummen (SHA-256 · MD5)",
        ])
    }

    pub fn tool_compare(&self) -> &'static str {
        self.pick([
            "파일 비교",
            "Compare files",
            "ファイルの比較",
            "比较文件",
            "Comparar archivos",
            "Dateien vergleichen",
        ])
    }

    pub fn tool_left(&self) -> &'static str {
        self.pick(["왼쪽", "Left", "左", "左侧", "Izquierda", "Links"])
    }

    pub fn tool_right(&self) -> &'static str {
        self.pick(["오른쪽", "Right", "右", "右侧", "Derecha", "Rechts"])
    }

    pub fn tool_identical(&self) -> &'static str {
        self.pick([
            "두 파일이 같습니다 (SHA-256 일치)",
            "The files are identical (SHA-256 match)",
            "2 つのファイルは同一です (SHA-256 一致)",
            "两个文件相同 (SHA-256 一致)",
            "Los archivos son idénticos (SHA-256 coincide)",
            "Die Dateien sind identisch (SHA-256 gleich)",
        ])
    }

    pub fn tool_different(&self) -> &'static str {
        self.pick([
            "두 파일이 다릅니다",
            "The files differ",
            "2 つのファイルは異なります",
            "两个文件不同",
            "Los archivos son distintos",
            "Die Dateien unterscheiden sich",
        ])
    }

    pub fn tool_sync(&self) -> &'static str {
        self.pick([
            "폴더 비교 및 동기화",
            "Compare and sync folders",
            "フォルダーの比較と同期",
            "比较并同步文件夹",
            "Comparar y sincronizar carpetas",
            "Ordner vergleichen und abgleichen",
        ])
    }

    pub fn tool_sync_selected(&self) -> &'static str {
        self.pick([
            "선택한 항목 동기화",
            "Sync the selected items",
            "選択した項目を同期",
            "同步所选项目",
            "Sincronizar los elementos elegidos",
            "Ausgewählte Elemente abgleichen",
        ])
    }

    pub fn tool_search(&self) -> &'static str {
        self.pick([
            "파일·내용 검색",
            "Search files and contents",
            "ファイルと内容の検索",
            "搜索文件和内容",
            "Buscar archivos y contenido",
            "Dateien und Inhalte suchen",
        ])
    }

    pub fn tool_search_name(&self) -> &'static str {
        self.pick([
            "파일 이름",
            "File name",
            "ファイル名",
            "文件名",
            "Nombre de archivo",
            "Dateiname",
        ])
    }

    pub fn tool_search_content(&self) -> &'static str {
        self.pick(["내용", "Contents", "内容", "内容", "Contenido", "Inhalt"])
    }

    pub fn tool_search_regex(&self) -> &'static str {
        self.pick([
            "정규식",
            "Regex",
            "正規表現",
            "正则表达式",
            "Regex",
            "Regex",
        ])
    }

    pub fn tool_search_now(&self) -> &'static str {
        self.pick(["검색", "Search", "検索", "搜索", "Buscar", "Suchen"])
    }

    pub fn tool_search_go(&self) -> &'static str {
        self.pick(["이동", "Go", "移動", "前往", "Ir", "Öffnen"])
    }

    pub fn tool_split(&self) -> &'static str {
        self.pick([
            "파일 분할",
            "Split a file",
            "ファイルの分割",
            "拆分文件",
            "Dividir un archivo",
            "Datei aufteilen",
        ])
    }

    pub fn tool_split_chunk(&self) -> &'static str {
        self.pick([
            "조각 크기 (KB)",
            "Part size (KB)",
            "分割サイズ (KB)",
            "分块大小 (KB)",
            "Tamaño de cada parte (KB)",
            "Teilgröße (KB)",
        ])
    }

    pub fn tool_split_button(&self) -> &'static str {
        self.pick(["분할", "Split", "分割", "拆分", "Dividir", "Aufteilen"])
    }

    pub fn tool_size(&self, size: &str) -> String {
        match self.lang {
            Language::Korean => format!("크기: {size}"),
            Language::English => format!("Size: {size}"),
            Language::Japanese => format!("サイズ: {size}"),
            Language::ChineseSimplified => format!("大小: {size}"),
            Language::Spanish => format!("Tamaño: {size}"),
            Language::German => format!("Größe: {size}"),
        }
    }

    pub fn status_synced(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("파일 {n}개를 동기화했습니다"),
            Language::English => format!("Synced {n} file(s)"),
            Language::Japanese => format!("{n} 件のファイルを同期しました"),
            Language::ChineseSimplified => format!("已同步 {n} 个文件"),
            Language::Spanish => format!("{n} archivo(s) sincronizados"),
            Language::German => format!("{n} Datei(en) abgeglichen"),
        }
    }

    pub fn status_split(&self, n: usize) -> String {
        match self.lang {
            Language::Korean => format!("조각 {n}개를 만들었습니다"),
            Language::English => format!("Created {n} part(s)"),
            Language::Japanese => format!("{n} 個に分割しました"),
            Language::ChineseSimplified => format!("已生成 {n} 个分块"),
            Language::Spanish => format!("{n} parte(s) creadas"),
            Language::German => format!("{n} Teil(e) erstellt"),
        }
    }

    pub fn status_failed(&self, detail: &str) -> String {
        match self.lang {
            Language::Korean => format!("실패: {detail}"),
            Language::English => format!("Failed: {detail}"),
            Language::Japanese => format!("失敗: {detail}"),
            Language::ChineseSimplified => format!("失败: {detail}"),
            Language::Spanish => format!("Error: {detail}"),
            Language::German => format!("Fehlgeschlagen: {detail}"),
        }
    }

    pub fn status_packed(&self, files: usize, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("파일 {files}개를 압축했습니다: {path}"),
            Language::English => format!("Packed {files} file(s) into {path}"),
            Language::Japanese => format!("{files} 件を圧縮しました: {path}"),
            Language::ChineseSimplified => format!("已打包 {files} 个文件: {path}"),
            Language::Spanish => format!("{files} archivo(s) comprimidos en {path}"),
            Language::German => format!("{files} Datei(en) gepackt: {path}"),
        }
    }

    pub fn status_packed_skipped(&self, files: usize, skipped: usize, path: &str) -> String {
        match self.lang {
            Language::Korean => {
                format!("파일 {files}개를 압축했습니다. 링크 {skipped}개는 건너뛰었습니다: {path}")
            }
            Language::English => {
                format!("Packed {files} file(s) into {path}. Skipped {skipped} link(s)")
            }
            Language::Japanese => {
                format!("{files} 件を圧縮しました。リンク {skipped} 件は除外しました: {path}")
            }
            Language::ChineseSimplified => {
                format!("已打包 {files} 个文件，跳过 {skipped} 个链接: {path}")
            }
            Language::Spanish => {
                format!(
                    "{files} archivo(s) comprimidos en {path}. Se omitieron {skipped} enlace(s)"
                )
            }
            Language::German => {
                format!("{files} Datei(en) gepackt: {path}. {skipped} Verknüpfung(en) übersprungen")
            }
        }
    }

    pub fn dlg_name_taken(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("이 이름이 이미 있습니다: {path}"),
            Language::English => format!("This name is already taken: {path}"),
            Language::Japanese => format!("この名前は既にあります: {path}"),
            Language::ChineseSimplified => format!("这个名称已经存在: {path}"),
            Language::Spanish => format!("Ese nombre ya existe: {path}"),
            Language::German => format!("Dieser Name ist schon vergeben: {path}"),
        }
    }

    pub fn dlg_hard_link(&self, names: u64, path: &str) -> String {
        match self.lang {
            Language::Korean => format!(
                "이 파일은 {names}개 이름이 같은 내용을 가리킵니다. 이 이름만 새 파일로 저장하면 다른 이름은 예전 내용을 유지합니다: {path}"
            ),
            Language::English => format!(
                "This file has {names} names for the same bytes. Saving this name as a new file leaves the other names unchanged: {path}"
            ),
            Language::Japanese => format!(
                "このファイルは {names} 個の名前が同じ内容を指しています。この名前だけ新しいファイルにすると、他の名前は以前の内容のままです: {path}"
            ),
            Language::ChineseSimplified => format!(
                "这个文件有 {names} 个名称指向同一内容。只把这个名称存成新文件时，其他名称保持原内容: {path}"
            ),
            Language::Spanish => format!(
                "Este archivo tiene {names} nombres para los mismos bytes. Guardar solo este nombre como archivo nuevo deja los demás igual: {path}"
            ),
            Language::German => format!(
                "Diese Datei hat {names} Namen für denselben Inhalt. Nur diesen Namen als neue Datei zu speichern lässt die anderen Namen unverändert: {path}"
            ),
        }
    }

    pub fn dlg_detach_this_name(&self) -> &'static str {
        self.pick([
            "이 이름만 따로 떼어 새 파일로 저장",
            "Save this name as its own file",
            "この名前だけ新しいファイルとして保存",
            "只把这个名称存成新文件",
            "Guardar este nombre como archivo nuevo",
            "Nur diesen Namen als neue Datei speichern",
        ])
    }

    pub fn status_read_only(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("읽기 전용이라 바꾸지 않았습니다: {path}"),
            Language::English => format!("Left unchanged because it is read-only: {path}"),
            Language::Japanese => format!("読み取り専用のため変更しませんでした: {path}"),
            Language::ChineseSimplified => format!("因为是只读，没有改动: {path}"),
            Language::Spanish => format!("No se cambió porque es de solo lectura: {path}"),
            Language::German => format!("Unverändert, weil schreibgeschützt: {path}"),
        }
    }

    pub fn status_file_changed(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("확인한 뒤에 파일이 바뀌어 쓰지 않았습니다: {path}"),
            Language::English => {
                format!("Not written because the file changed after the question: {path}")
            }
            Language::Japanese => {
                format!("確認の後にファイルが変わったため書き込みませんでした: {path}")
            }
            Language::ChineseSimplified => format!("确认之后文件已改变，没有写入: {path}"),
            Language::Spanish => {
                format!("No se escribió porque el archivo cambió tras la pregunta: {path}")
            }
            Language::German => {
                format!("Nicht geschrieben, weil die Datei nach der Frage geändert wurde: {path}")
            }
        }
    }

    pub fn status_extracted(&self, files: usize, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("파일 {files}개를 풀었습니다: {path}"),
            Language::English => format!("Extracted {files} file(s) to {path}"),
            Language::Japanese => format!("{files} 件を展開しました: {path}"),
            Language::ChineseSimplified => format!("已解压 {files} 个文件: {path}"),
            Language::Spanish => format!("{files} archivo(s) extraídos en {path}"),
            Language::German => format!("{files} Datei(en) entpackt: {path}"),
        }
    }

    pub fn status_extracted_renamed(&self, files: usize, path: &str) -> String {
        match self.lang {
            Language::Korean => {
                format!("같은 이름이 있어 새 이름에 파일 {files}개를 풀었습니다: {path}")
            }
            Language::English => {
                format!("That name was taken, so extracted {files} file(s) to {path}")
            }
            Language::Japanese => {
                format!("同じ名前があったため、別の名前に {files} 件を展開しました: {path}")
            }
            Language::ChineseSimplified => {
                format!("名称已存在，已将 {files} 个文件解压到新名称: {path}")
            }
            Language::Spanish => {
                format!("Ese nombre ya existía, así que se extrajeron {files} archivo(s) en {path}")
            }
            Language::German => {
                format!("Der Name war belegt, daher {files} Datei(en) entpackt nach {path}")
            }
        }
    }

    pub fn status_combined(&self, size: &str, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("{size}를 합쳤습니다: {path}"),
            Language::English => format!("Combined {size} into {path}"),
            Language::Japanese => format!("{size} を結合しました: {path}"),
            Language::ChineseSimplified => format!("已合并 {size}: {path}"),
            Language::Spanish => format!("{size} combinados en {path}"),
            Language::German => format!("{size} zusammengefügt: {path}"),
        }
    }

    pub fn status_renamed_copy(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("같은 이름이 있어 새 이름으로 저장했습니다: {path}"),
            Language::English => format!("That name was taken, so this was saved as {path}"),
            Language::Japanese => format!("同じ名前があったため、別の名前で保存しました: {path}"),
            Language::ChineseSimplified => format!("名称已存在，已另存为: {path}"),
            Language::Spanish => format!("Ese nombre ya existía, así que se guardó como {path}"),
            Language::German => format!("Der Name war belegt, daher gespeichert als {path}"),
        }
    }

    pub fn status_preview_limited(&self) -> &'static str {
        self.pick([
            "파일이 커서 앞부분만 미리 봅니다",
            "The file is large, so only the beginning is shown",
            "ファイルが大きいため、先頭だけを表示しています",
            "文件较大，仅显示开头部分",
            "El archivo es grande, así que solo se muestra el principio",
            "Die Datei ist groß, daher wird nur der Anfang gezeigt",
        ])
    }

    pub fn status_refused_link(&self, path: &str) -> String {
        match self.lang {
            Language::Korean => format!("링크에는 쓰지 않습니다: {path}"),
            Language::English => format!("Not written through a link: {path}"),
            Language::Japanese => format!("リンク先には書きません: {path}"),
            Language::ChineseSimplified => format!("不会通过链接写入: {path}"),
            Language::Spanish => format!("No se escribe a través de un enlace: {path}"),
            Language::German => format!("Nicht über eine Verknüpfung geschrieben: {path}"),
        }
    }

    pub fn menu_detach_tab(&self) -> &'static str {
        self.pick([
            "이 탭을 새 창으로 분리",
            "Move tab to a new window",
            "このタブを新しいウィンドウへ",
            "将此标签移到新窗口",
            "Mover la pestaña a una ventana nueva",
            "Tab in neues Fenster verschieben",
        ])
    }

    pub fn menu_duplicate_tab(&self) -> &'static str {
        self.pick([
            "탭 복제",
            "Duplicate tab",
            "タブを複製",
            "复制标签",
            "Duplicar pestaña",
            "Tab duplizieren",
        ])
    }

    pub fn menu_lock_tab(&self) -> &'static str {
        self.pick([
            "탭 잠금",
            "Lock tab",
            "タブをロック",
            "锁定标签",
            "Bloquear pestaña",
            "Tab sperren",
        ])
    }

    pub fn menu_unlock_tab(&self) -> &'static str {
        self.pick([
            "탭 잠금 해제",
            "Unlock tab",
            "タブのロックを解除",
            "解锁标签",
            "Desbloquear pestaña",
            "Tab entsperren",
        ])
    }

    pub fn menu_close_tab(&self) -> &'static str {
        self.pick([
            "탭 닫기",
            "Close tab",
            "タブを閉じる",
            "关闭标签",
            "Cerrar pestaña",
            "Tab schließen",
        ])
    }

    pub fn menu_zip(&self) -> &'static str {
        self.pick([
            "ZIP으로 압축",
            "Compress to ZIP",
            "ZIP に圧縮",
            "压缩为 ZIP",
            "Comprimir en ZIP",
            "Als ZIP komprimieren",
        ])
    }

    pub fn menu_unzip(&self) -> &'static str {
        self.pick([
            "여기에 ZIP 압축 풀기",
            "Extract ZIP here",
            "ここに ZIP を展開",
            "在此解压 ZIP",
            "Extraer el ZIP aquí",
            "ZIP hier entpacken",
        ])
    }

    pub fn menu_combine(&self) -> &'static str {
        self.pick([
            "분할 파일 합치기 (.001)",
            "Combine split parts (.001)",
            "分割ファイルを結合 (.001)",
            "合并分块文件 (.001)",
            "Unir partes divididas (.001)",
            "Geteilte Teile zusammenfügen (.001)",
        ])
    }

    pub fn notices_menu(&self) -> &'static str {
        self.pick([
            "오픈소스 고지…",
            "Open-source notices…",
            "オープンソースに関する表示…",
            "开源声明…",
            "Avisos de código abierto…",
            "Open-Source-Hinweise…",
        ])
    }

    pub fn notices_title(&self) -> &'static str {
        self.pick([
            "오픈소스 고지",
            "Open-source notices",
            "オープンソースに関する表示",
            "开源声明",
            "Avisos de código abierto",
            "Open-Source-Hinweise",
        ])
    }

    /// Text exposed for accessibility can be read by other programs in this
    /// desktop session. On Linux, AccessKit follows the desktop accessibility
    /// setting and uses AT-SPI. On Windows, any UI Automation client that
    /// attaches can read it. The text includes, for example, file paths,
    /// preview contents, search text and AI panel text.
    pub fn screen_reader_notice(&self) -> &'static str {
        self.pick([
            "같은 데스크톱 세션의 다른 프로그램이 접근성으로 공개된 글을 읽을 수 있습니다. 예를 들어 파일 경로, 미리보기 내용, 검색 글, AI 패널의 글입니다. Linux에서는 데스크톱의 접근성 설정을 따라 AccessKit이 AT-SPI로 전달합니다. Windows에서는 UI Automation(UIA) 클라이언트가 연결되면 그 글을 읽을 수 있습니다.",
            "Other programs in the same desktop session can read text this program exposes for accessibility, for example file paths, preview contents, search text and AI panel text. On Linux, AccessKit follows the desktop accessibility setting and exposes that text through AT-SPI. On Windows, any UI Automation (UIA) client that attaches can read it.",
            "同じデスクトップセッションの他のプログラムは、アクセシビリティとして公開された文字を読めます。たとえばファイルのパス、プレビューの内容、検索の文字、AIパネルの文字です。Linuxではデスクトップのアクセシビリティ設定に従い、AccessKitがAT-SPIで渡します。Windowsでは、UIAクライアントが接続するとその文字を読めます。",
            "同一桌面会话中的其他程序可以读取本程序为无障碍功能公开的文字，例如文件路径、预览内容、搜索文字和 AI 面板中的文字。在 Linux 上，AccessKit 跟随桌面的无障碍设置，通过 AT-SPI 提供这些文字。在 Windows 上，任何接入的 UIA 客户端都可以读取这些文字。",
            "Otros programas de la misma sesión de escritorio pueden leer el texto que este programa expone para la accesibilidad, por ejemplo las rutas de los archivos, el contenido de la vista previa, el texto de búsqueda y el texto del panel de IA. En Linux, AccessKit sigue el ajuste de accesibilidad del escritorio y lo expone por AT-SPI. En Windows, cualquier cliente de UIA que se conecte puede leerlo.",
            "Andere Programme derselben Desktop-Sitzung können Text lesen, den dieses Programm für die Barrierefreiheit bereitstellt, zum Beispiel Dateipfade, Vorschauinhalte, Suchtext und den Text im KI-Bereich. Unter Linux folgt AccessKit der Einstellung für Barrierefreiheit der Arbeitsumgebung und gibt den Text über AT-SPI weiter. Unter Windows kann jeder UIA-Client, der sich verbindet, ihn lesen.",
        ])
    }

    pub fn notices_intro(&self) -> &'static str {
        self.pick([
            "이 프로그램에는 아래 오픈소스 글꼴, 아이콘, 라이브러리가 들어 있습니다. 각 항목은 해당 라이선스를 따릅니다.",
            "This program includes the open-source fonts, icons and libraries below. Each one is used under its own licence.",
            "このプログラムには以下のオープンソースのフォント、アイコン、ライブラリが含まれています。それぞれのライセンスに従って使用しています。",
            "本程序包含以下开源字体、图标和库，各自按其许可证使用。",
            "Este programa incluye las fuentes, iconos y bibliotecas de código abierto siguientes. Cada uno se usa según su propia licencia.",
            "Dieses Programm enthält die folgenden Open-Source-Schriften, -Symbole und -Bibliotheken. Alle werden unter ihrer jeweiligen Lizenz verwendet.",
        ])
    }

    /// What `notices::NOTICES[i]` is used for.
    pub fn notices_used_for(&self, i: usize) -> &'static str {
        match i {
            0 => self.pick([
                "화면 글꼴",
                "Interface font",
                "画面のフォント",
                "界面字体",
                "Fuente de la interfaz",
                "Oberflächenschrift",
            ]),
            1 => self.pick([
                "화면 아이콘",
                "Interface icons",
                "画面のアイコン",
                "界面图标",
                "Iconos de la interfaz",
                "Oberflächensymbole",
            ]),
            2 => self.pick([
                "고정폭 글자, 기호, 이모지",
                "Monospace text, symbols and emoji",
                "等幅文字・記号・絵文字",
                "等宽文字、符号和表情",
                "Texto monoespaciado, símbolos y emoji",
                "Festbreitenschrift, Symbole und Emoji",
            ]),
            _ => self.pick([
                "동영상 미리보기 (받을 때만 설치, 링크하지 않음)",
                "Video preview (installed only when downloaded, not linked)",
                "動画プレビュー (ダウンロード時のみ導入、リンクしない)",
                "视频预览（仅在下载时安装，不链接）",
                "Vista previa de vídeo (se instala solo al descargar, sin enlazar)",
                "Videovorschau (nur bei Download installiert, nicht verlinkt)",
            ]),
        }
    }

    pub fn notices_full_text(&self) -> &'static str {
        self.pick([
            "라이선스 전문",
            "Full licence text",
            "ライセンス全文",
            "许可证全文",
            "Texto completo de la licencia",
            "Vollständiger Lizenztext",
        ])
    }

    pub fn notices_app_icon(&self) -> &'static str {
        self.pick([
            "앱 아이콘",
            "App icon",
            "アプリアイコン",
            "应用图标",
            "Icono de la aplicación",
            "App-Symbol",
        ])
    }

    pub fn notices_app_icon_line(&self) -> &'static str {
        self.pick([
            "이 프로젝트를 위해 직접 만든 디자인으로, 제3자 저작물이 아닙니다.",
            "Original artwork made for this project; not third-party material.",
            "このプロジェクトのために制作したオリジナルのデザインで、第三者の著作物ではありません。",
            "为本项目原创设计，不属于第三方作品。",
            "Diseño original creado para este proyecto; no es material de terceros.",
            "Eigenes, für dieses Projekt gestaltetes Motiv; kein Material Dritter.",
        ])
    }

    /// Points to `notices::RUST_LICENSES_FILE`.
    pub fn notices_crates_line(&self) -> &'static str {
        self.pick([
            "전체 목록과 라이선스 전문: THIRD_PARTY_LICENSES_RUST.txt",
            "Full list and licence texts: THIRD_PARTY_LICENSES_RUST.txt",
            "全一覧とライセンス全文: THIRD_PARTY_LICENSES_RUST.txt",
            "完整列表和许可证全文：THIRD_PARTY_LICENSES_RUST.txt",
            "Lista completa y textos de las licencias: THIRD_PARTY_LICENSES_RUST.txt",
            "Vollständige Liste und Lizenztexte: THIRD_PARTY_LICENSES_RUST.txt",
        ])
    }

    pub fn notices_rust_title(&self) -> &'static str {
        self.pick([
            "Rust 라이브러리",
            "Rust libraries",
            "Rust ライブラリ",
            "Rust 库",
            "Bibliotecas de Rust",
            "Rust-Bibliotheken",
        ])
    }

    pub fn notices_rust_count(&self, crates: usize) -> String {
        match self.lang {
            Language::Korean => format!("프로그램에 링크된 Rust 크레이트 {crates}개와 각 라이선스"),
            Language::English => format!(
                "The {crates} Rust crates linked into the program, each under its own licence"
            ),
            Language::Japanese => format!(
                "プログラムにリンクされた Rust クレート {crates} 個と、それぞれのライセンス"
            ),
            Language::ChineseSimplified => {
                format!("程序链接的 {crates} 个 Rust crate 及其各自的许可证")
            }
            Language::Spanish => format!(
                "Los {crates} crates de Rust enlazados en el programa, cada uno con su licencia"
            ),
            Language::German => format!(
                "Die {crates} in das Programm gelinkten Rust-Crates, jeweils unter eigener Lizenz"
            ),
        }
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

    pub fn sort_ascending(&self) -> &'static str {
        self.pick([
            "오름차순",
            "ascending",
            "昇順",
            "升序",
            "ascendente",
            "aufsteigend",
        ])
    }

    pub fn sort_descending(&self) -> &'static str {
        self.pick([
            "내림차순",
            "descending",
            "降順",
            "降序",
            "descendente",
            "absteigend",
        ])
    }

    /// The spoken name of `/`, which is not a file name.
    pub fn root_folder(&self) -> &'static str {
        self.pick([
            "루트",
            "Root",
            "ルート",
            "根目录",
            "Raíz",
            "Stammverzeichnis",
        ])
    }

    pub fn path_field(&self) -> &'static str {
        self.pick(["경로", "Path", "パス", "路径", "Ruta", "Pfad"])
    }

    pub fn terminal_command(&self) -> &'static str {
        self.pick([
            "명령 입력",
            "Command",
            "コマンド入力",
            "输入命令",
            "Comando",
            "Befehl",
        ])
    }

    pub fn shell_choice(&self) -> &'static str {
        self.pick(["셸", "Shell", "シェル", "命令行", "Intérprete", "Shell"])
    }

    pub fn preview_close(&self) -> &'static str {
        self.pick([
            "닫기 (Space / Esc)",
            "Close (Space / Esc)",
            "閉じる (Space / Esc)",
            "关闭 (Space / Esc)",
            "Cerrar (Space / Esc)",
            "Schließen (Space / Esc)",
        ])
    }

    pub fn preview_maximize(&self) -> &'static str {
        self.pick([
            "최대화/복원",
            "Maximize",
            "最大化/元に戻す",
            "最大化/还原",
            "Maximizar",
            "Maximieren",
        ])
    }

    pub fn preview_next(&self) -> &'static str {
        self.pick([
            "다음 항목",
            "Next item",
            "次の項目",
            "下一项",
            "Elemento siguiente",
            "Nächster Eintrag",
        ])
    }

    pub fn preview_previous(&self) -> &'static str {
        self.pick([
            "이전 항목",
            "Previous item",
            "前の項目",
            "上一项",
            "Elemento anterior",
            "Vorheriger Eintrag",
        ])
    }

    pub fn preview_none_selected(&self) -> &'static str {
        self.pick([
            "선택된 파일이나 폴더가 없습니다.",
            "No file or folder selected.",
            "選択されたファイルやフォルダーがありません。",
            "没有选中的文件或文件夹。",
            "No hay ningún archivo ni carpeta seleccionado.",
            "Keine Datei oder kein Ordner ausgewählt.",
        ])
    }

    pub fn preview_type(&self) -> &'static str {
        self.pick(["분류", "Type", "種類", "类型", "Tipo", "Art"])
    }

    pub fn preview_modified_short(&self) -> &'static str {
        self.pick([
            "수정일",
            "Modified",
            "更新日",
            "修改日",
            "Modificado",
            "Geändert",
        ])
    }

    pub fn preview_path(&self) -> &'static str {
        self.pick(["경로", "Path", "パス", "路径", "Ruta", "Pfad"])
    }

    pub fn preview_file_info(&self) -> &'static str {
        self.pick([
            "파일 정보",
            "File info",
            "ファイル情報",
            "文件信息",
            "Información del archivo",
            "Dateiinfo",
        ])
    }

    pub fn preview_folders(&self) -> &'static str {
        self.pick([
            "폴더",
            "Folders",
            "フォルダー",
            "文件夹",
            "Carpetas",
            "Ordner",
        ])
    }

    pub fn preview_files(&self) -> &'static str {
        self.pick(["파일", "Files", "ファイル", "文件", "Archivos", "Dateien"])
    }

    pub fn preview_prev_page(&self) -> &'static str {
        self.pick([
            "이전 페이지",
            "Previous page",
            "前のページ",
            "上一页",
            "Página anterior",
            "Vorherige Seite",
        ])
    }

    pub fn preview_next_page(&self) -> &'static str {
        self.pick([
            "다음 페이지",
            "Next page",
            "次のページ",
            "下一页",
            "Página siguiente",
            "Nächste Seite",
        ])
    }

    pub fn preview_pause(&self) -> &'static str {
        self.pick(["일시정지", "Pause", "一時停止", "暂停", "Pausa", "Pause"])
    }

    pub fn preview_play(&self) -> &'static str {
        self.pick(["재생", "Play", "再生", "播放", "Reproducir", "Wiedergabe"])
    }

    pub fn preview_stop(&self) -> &'static str {
        self.pick(["정지", "Stop", "停止", "停止", "Detener", "Stopp"])
    }

    pub fn preview_open_player(&self) -> &'static str {
        self.pick([
            "🗔 외부 플레이어",
            "🗔 Open Player",
            "🗔 外部プレーヤー",
            "🗔 外部播放器",
            "🗔 Abrir reproductor",
            "🗔 Externer Player",
        ])
    }

    pub fn preview_find(&self) -> &'static str {
        self.pick([
            "검색...",
            "Find...",
            "検索...",
            "搜索...",
            "Buscar...",
            "Suchen...",
        ])
    }

    pub fn preview_edit(&self) -> &'static str {
        self.pick([
            "✏ 편집",
            "✏ Edit",
            "✏ 編集",
            "✏ 编辑",
            "✏ Editar",
            "✏ Bearbeiten",
        ])
    }

    pub fn preview_save(&self) -> &'static str {
        self.pick([
            "💾 저장",
            "💾 Save",
            "💾 保存",
            "💾 保存",
            "💾 Guardar",
            "💾 Speichern",
        ])
    }

    pub fn preview_saved(&self) -> &'static str {
        self.pick([
            "✓ 저장됨",
            "✓ Saved",
            "✓ 保存しました",
            "✓ 已保存",
            "✓ Guardado",
            "✓ Gespeichert",
        ])
    }

    pub fn preview_unavailable(&self) -> &'static str {
        self.pick([
            "미리보기를 사용할 수 없습니다.",
            "No preview available.",
            "プレビューできません。",
            "无法预览。",
            "No hay vista previa.",
            "Keine Vorschau verfügbar.",
        ])
    }

    pub fn preview_no_page_text(&self) -> &'static str {
        self.pick([
            "(이 페이지에서 추출할 텍스트가 없습니다)",
            "(No extractable text on this page)",
            "(このページから取り出せる文字はありません)",
            "(此页没有可提取的文本)",
            "(No hay texto extraíble en esta página)",
            "(Auf dieser Seite ist kein Text zu entnehmen)",
        ])
    }

    pub fn preview_refused_link(&self) -> &'static str {
        self.pick([
            "링크를 거부했습니다: {}",
            "refused a link: {}",
            "リンクを拒否しました: {}",
            "已拒绝链接：{}",
            "se rechazó un enlace: {}",
            "Link abgelehnt: {}",
        ])
    }

    /// The file itself could not be opened. Not a link refusal.
    pub fn preview_file_unopenable(&self) -> &'static str {
        self.pick([
            "파일을 열 수 없습니다: {}",
            "Could not open the file: {}",
            "ファイルを開けません: {}",
            "无法打开文件：{}",
            "No se pudo abrir el archivo: {}",
            "Die Datei konnte nicht geöffnet werden: {}",
        ])
    }

    pub fn preview_reading(&self) -> &'static str {
        self.pick([
            "읽는 중…",
            "Reading…",
            "読み込み中…",
            "正在读取…",
            "Leyendo…",
            "Wird gelesen…",
        ])
    }

    pub fn preview_counting(&self) -> &'static str {
        self.pick([
            "계산 중…",
            "Calculating…",
            "計算中…",
            "正在计算…",
            "Calculando…",
            "Wird berechnet…",
        ])
    }

    pub fn preview_unread_dirs(&self) -> &'static str {
        self.pick([
            "일부 폴더를 읽지 못함({}개)",
            "Some folders could not be read ({})",
            "一部のフォルダーを読めませんでした（{}個）",
            "有些文件夹未能读取（{}个）",
            "No se pudieron leer algunas carpetas ({})",
            "Einige Ordner konnten nicht gelesen werden ({})",
        ])
    }

    pub fn preview_class_section(&self) -> &'static str {
        self.pick([
            "분류",
            "Classification",
            "分類",
            "分类",
            "Clasificación",
            "Klassifizierung",
        ])
    }

    pub fn preview_class_none(&self) -> &'static str {
        self.pick([
            "분류 없음",
            "No classification",
            "分類なし",
            "无分类",
            "Sin clasificación",
            "Keine Klassifizierung",
        ])
    }

    pub fn preview_taken(&self) -> &'static str {
        self.pick([
            "찍은 날짜",
            "Taken",
            "撮影日",
            "拍摄日期",
            "Fecha",
            "Aufnahmedatum",
        ])
    }

    pub fn preview_camera(&self) -> &'static str {
        self.pick(["카메라", "Camera", "カメラ", "相机", "Cámara", "Kamera"])
    }

    pub fn preview_resolution(&self) -> &'static str {
        self.pick([
            "해상도",
            "Resolution",
            "解像度",
            "分辨率",
            "Resolución",
            "Auflösung",
        ])
    }

    pub fn preview_gps(&self) -> &'static str {
        self.pick(["위치", "Location", "位置", "位置", "Ubicación", "Ort"])
    }

    pub fn drive_free(&self) -> &'static str {
        self.pick([
            "{} · {} 남음",
            "{} · {} free",
            "{} · 残り {}",
            "{} · 剩余 {}",
            "{} · {} libres",
            "{} · {} frei",
        ])
    }

    pub fn status_free(&self) -> &'static str {
        self.pick([
            "{} 남음",
            "{} free",
            "残り {}",
            "剩余 {}",
            "{} libres",
            "{} frei",
        ])
    }

    pub fn status_receiving(&self) -> &'static str {
        self.pick([
            "받는 중 {}%",
            "Receiving {}%",
            "受信中 {}%",
            "正在接收 {}%",
            "Recibiendo {}%",
            "Empfang {}%",
        ])
    }

    pub fn settings_tab(&self) -> &'static str {
        self.pick([
            "설정",
            "Settings",
            "設定",
            "设置",
            "Ajustes",
            "Einstellungen",
        ])
    }

    pub fn settings_find(&self) -> &'static str {
        self.pick([
            "설정 찾기",
            "Find a setting",
            "設定を探す",
            "查找设置",
            "Buscar un ajuste",
            "Einstellung suchen",
        ])
    }

    pub fn settings_save_failed(&self) -> &'static str {
        self.pick([
            "설정을 저장하지 못했습니다: {}",
            "Could not save settings: {}",
            "設定を保存できませんでした: {}",
            "未能保存设置：{}",
            "No se pudieron guardar los ajustes: {}",
            "Einstellungen konnten nicht gespeichert werden: {}",
        ])
    }

    /// Title and subtitle of one settings section, in nav order.
    pub fn settings_section(&self, index: u8) -> (&'static str, &'static str) {
        match index {
            0 => (
                self.pick(["일반", "General", "一般", "常规", "General", "Allgemein"]),
                self.pick([
                    "언어, 숨김 파일, 상태 표시줄",
                    "Language, hidden files, status bar",
                    "言語、隠しファイル、ステータスバー",
                    "语言、隐藏文件、状态栏",
                    "Idioma, archivos ocultos, barra de estado",
                    "Sprache, versteckte Dateien, Statusleiste",
                ]),
            ),
            1 => (
                self.pick([
                    "모양",
                    "Appearance",
                    "外観",
                    "外观",
                    "Apariencia",
                    "Darstellung",
                ]),
                self.pick([
                    "밝은 테마와 어두운 테마",
                    "Light and dark theme",
                    "ライトテーマとダークテーマ",
                    "浅色主题和深色主题",
                    "Tema claro y oscuro",
                    "Helles und dunkles Design",
                ]),
            ),
            2 => (
                self.pick(["검색", "Search", "検索", "搜索", "Búsqueda", "Suche"]),
                self.pick([
                    "내용 검색과 의미 검색",
                    "Content and meaning search",
                    "内容検索と意味検索",
                    "内容搜索和语义搜索",
                    "Búsqueda de contenido y de significado",
                    "Inhalts- und Bedeutungssuche",
                ]),
            ),
            3 => (
                self.ai_connections_button(),
                self.pick([
                    "기능과 외부 연결",
                    "Features and connections",
                    "機能と外部接続",
                    "功能和外部连接",
                    "Funciones y conexiones",
                    "Funktionen und Verbindungen",
                ]),
            ),
            4 => (
                self.pick([
                    "로컬 AI 모델",
                    "Local AI models",
                    "ローカル AI モデル",
                    "本地 AI 模型",
                    "Modelos de AI locales",
                    "Lokale AI-Modelle",
                ]),
                self.pick([
                    "이 컴퓨터의 모델",
                    "Models on this computer",
                    "このコンピューターのモデル",
                    "这台电脑上的模型",
                    "Modelos de este equipo",
                    "Modelle auf diesem Computer",
                ]),
            ),
            5 => (
                self.pick([
                    "단축키",
                    "Shortcuts",
                    "ショートカット",
                    "快捷键",
                    "Atajos",
                    "Kurzbefehle",
                ]),
                self.pick([
                    "이미 있는 키",
                    "Keys that already exist",
                    "既にあるキー",
                    "已有的按键",
                    "Teclas que ya existen",
                    "Tasten, die es schon gibt",
                ]),
            ),
            _ => (
                self.pick([
                    "정보·오픈소스 고지",
                    "About and notices",
                    "情報とオープンソース表示",
                    "关于与开源声明",
                    "Información y avisos",
                    "Info und Hinweise",
                ]),
                self.pick([
                    "버전과 라이선스 고지",
                    "Version and license notices",
                    "バージョンとライセンス表示",
                    "版本和许可证声明",
                    "Versión y avisos de licencia",
                    "Version und Lizenzhinweise",
                ]),
            ),
        }
    }

    pub fn settings_hidden(&self) -> &'static str {
        self.pick([
            "숨김 파일 표시",
            "Show hidden files",
            "隠しファイルを表示",
            "显示隐藏文件",
            "Mostrar archivos ocultos",
            "Versteckte Dateien anzeigen",
        ])
    }

    pub fn settings_status_bar(&self) -> &'static str {
        self.pick([
            "상태 표시줄",
            "Status bar",
            "ステータスバー",
            "状态栏",
            "Barra de estado",
            "Statusleiste",
        ])
    }

    pub fn settings_sidebar(&self) -> &'static str {
        self.pick([
            "탐색 사이드바",
            "Navigation sidebar",
            "ナビゲーションのサイドバー",
            "导航侧栏",
            "Barra de navegación",
            "Navigationsleiste",
        ])
    }

    pub fn settings_light(&self) -> &'static str {
        self.pick(["밝게", "Light", "ライト", "浅色", "Claro", "Hell"])
    }

    pub fn settings_dark(&self) -> &'static str {
        self.pick(["어둡게", "Dark", "ダーク", "深色", "Oscuro", "Dunkel"])
    }

    pub fn preview_xz_no_decoder(&self) -> &'static str {
        self.pick([
            "xz 압축을 열 디코더가 없습니다.",
            "There is no decoder for this xz archive.",
            "この xz アーカイブを開くデコーダーがありません。",
            "没有可用于此 xz 压缩包的解码器。",
            "No hay un decodificador para este archivo xz.",
            "Für dieses xz-Archiv ist kein Decoder vorhanden.",
        ])
    }

    pub fn preview_animated_webp(&self) -> &'static str {
        self.pick([
            "움직이는 WebP는 이 빌드가 연결하지 않은 WebP 디코더가 있어야 재생됩니다.",
            "Animated WebP plays only with a WebP decoder this build does not link.",
            "アニメーション WebP は、このビルドがリンクしていない WebP デコーダーがないと再生できません。",
            "动态 WebP 只能用这个构建没有链接的 WebP 解码器播放。",
            "El WebP animado solo se reproduce con un decodificador WebP que esta compilación no enlaza.",
            "Animiertes WebP wird nur mit einem WebP-Decoder abgespielt, den dieser Build nicht einbindet.",
        ])
    }

    pub fn preview_pdf_version(&self) -> &'static str {
        self.pick([
            "📕 PDF 버전 {}",
            "📕 PDF v{}",
            "📕 PDF バージョン {}",
            "📕 PDF 版本 {}",
            "📕 PDF versión {}",
            "📕 PDF Version {}",
        ])
    }

    pub fn preview_archive_items(&self) -> &'static str {
        self.pick([
            "📦 {}개 · {}",
            "📦 {} items · {}",
            "📦 {} 項目 · {}",
            "📦 {} 项 · {}",
            "📦 {} elementos · {}",
            "📦 {} Einträge · {}",
        ])
    }

    pub fn preview_hex_head(&self) -> &'static str {
        self.pick([
            "🗎 16진수 ({} B)",
            "🗎 Hex ({} B)",
            "🗎 16進数 ({} B)",
            "🗎 十六进制 ({} B)",
            "🗎 Hexadecimal ({} B)",
            "🗎 Hexadezimal ({} B)",
        ])
    }

    pub fn exe_label(&self, label: ExeLabel) -> &'static str {
        self.pick(label.texts())
    }

    pub fn preview_line_count(&self) -> &'static str {
        self.pick([
            "{}줄",
            "{} lines",
            "{} 行",
            "{}行",
            "{} líneas",
            "{} Zeilen",
        ])
    }

    pub fn preview_media_rate(&self) -> &'static str {
        self.pick([
            "· {} Hz ({}채널)",
            "· {} Hz ({} ch)",
            "· {} Hz ({} チャンネル)",
            "· {} Hz ({} 声道)",
            "· {} Hz ({} canales)",
            "· {} Hz ({} Kanäle)",
        ])
    }

    pub fn preview_saved_name(&self) -> &'static str {
        self.pick([
            "저장됨",
            "saved",
            "保存済み",
            "已保存",
            "guardado",
            "gespeichert",
        ])
    }

    pub fn preview_media_video(&self) -> &'static str {
        self.pick(["동영상", "Video", "動画", "视频", "Vídeo", "Video"])
    }

    pub fn preview_media_audio(&self) -> &'static str {
        self.pick(["오디오", "Audio", "オーディオ", "音频", "Audio", "Audio"])
    }

    pub fn preview_media_stream(&self) -> &'static str {
        self.pick([
            "{} 미디어 스트림",
            "{} Media Stream",
            "{} メディアストリーム",
            "{} 媒体流",
            "{} flujo multimedia",
            "{} Medienstream",
        ])
    }

    pub fn preview_media_flac(&self) -> &'static str {
        self.pick([
            "FLAC 오디오",
            "FLAC",
            "FLAC オーディオ",
            "FLAC 音频",
            "Audio FLAC",
            "FLAC-Audio",
        ])
    }

    pub fn preview_media_mpeg(&self) -> &'static str {
        self.pick([
            "MPEG 오디오 레이어 III",
            "MPEG Audio Layer III",
            "MPEG オーディオレイヤー III",
            "MPEG 音频层 III",
            "Capa III de audio MPEG",
            "MPEG-Audio-Layer III",
        ])
    }

    pub fn preview_media_wave(&self) -> &'static str {
        self.pick([
            "RIFF WAVE PCM 오디오",
            "RIFF WAVE PCM Audio",
            "RIFF WAVE PCM オーディオ",
            "RIFF WAVE PCM 音频",
            "Audio PCM RIFF WAVE",
            "RIFF-WAVE-PCM-Audio",
        ])
    }

    pub fn preview_media_mp4(&self) -> &'static str {
        self.pick([
            "ISO BMFF / MP4 컨테이너 (브랜드: {})",
            "ISO BMFF / MP4 Container (brand: {})",
            "ISO BMFF / MP4 コンテナ (ブランド: {})",
            "ISO BMFF / MP4 容器 (品牌: {})",
            "Contenedor ISO BMFF / MP4 (marca: {})",
            "ISO-BMFF-/MP4-Container (Marke: {})",
        ])
    }

    pub fn preview_media_id3(&self) -> &'static str {
        self.pick([
            "MPEG 오디오 레이어 III (ID3v2.{})",
            "MPEG Audio Layer III (ID3v2.{})",
            "MPEG オーディオレイヤー III (ID3v2.{})",
            "MPEG 音频层 III (ID3v2.{})",
            "Capa III de audio MPEG (ID3v2.{})",
            "MPEG-Audio-Layer III (ID3v2.{})",
        ])
    }

    pub fn preview_pdf_page_empty(&self) -> &'static str {
        self.pick([
            "[페이지 {} / {}]\n(벡터 그래픽·스트림이거나 글꼴이 포함되어 있습니다)",
            "[Page {} / {}]\n(Page contains vector graphics/streams or embedded fonts)",
            "[ページ {} / {}]\n(ベクターグラフィック、ストリーム、または埋め込みフォントです)",
            "[第 {} / {} 页]\n(此页是矢量图形、流或嵌入字体)",
            "[Página {} / {}]\n(La página contiene gráficos vectoriales, flujos o fuentes incrustadas)",
            "[Seite {} / {}]\n(Die Seite enthält Vektorgrafiken, Streams oder eingebettete Schriften)",
        ])
    }

    pub fn preview_pdf_page(&self) -> &'static str {
        self.pick([
            "[페이지 {} / {}]\n\n{}",
            "[Page {} / {}]\n\n{}",
            "[ページ {} / {}]\n\n{}",
            "[第 {} / {} 页]\n\n{}",
            "[Página {} / {}]\n\n{}",
            "[Seite {} / {}]\n\n{}",
        ])
    }

    pub fn preview_pdf_unreadable(&self) -> &'static str {
        self.pick([
            "PDF 파일을 읽을 수 없습니다.",
            "Unable to read PDF file.",
            "PDF ファイルを読めません。",
            "无法读取 PDF 文件。",
            "No se puede leer el archivo PDF.",
            "Die PDF-Datei kann nicht gelesen werden.",
        ])
    }

    pub fn preview_pdf_document(&self) -> &'static str {
        self.pick([
            "PDF 문서 ({}바이트)",
            "PDF Document ({} bytes)",
            "PDF 文書 ({} バイト)",
            "PDF 文档 ({} 字节)",
            "Documento PDF ({} bytes)",
            "PDF-Dokument ({} Bytes)",
        ])
    }

    pub fn zoom_in(&self) -> &'static str {
        self.pick([
            "줌 확대",
            "Zoom in",
            "ズームイン",
            "放大",
            "Acercar",
            "Vergrößern",
        ])
    }

    pub fn zoom_out(&self) -> &'static str {
        self.pick([
            "줌 축소",
            "Zoom out",
            "ズームアウト",
            "缩小",
            "Alejar",
            "Verkleinern",
        ])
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

    /// Short status-bar reminder for Shift ranges and Ctrl/command toggles.
    pub fn selection_keys_hint(&self) -> &'static str {
        self.pick([
            "화살표 선택 · Shift 범위",
            "Arrows select · Shift range",
            "矢印で選択 · Shift 範囲",
            "方向键选择 · Shift 范围",
            "Flechas seleccionan · Shift rango",
            "Pfeile wählen · Umschalt Bereich",
        ])
    }

    /// Status-bar name of the file a Shift range starts from.
    pub fn selection_anchor(&self, name: &str) -> String {
        match self.lang {
            Language::Korean => format!("기준: {name}"),
            Language::English => format!("Anchor: {name}"),
            Language::Japanese => format!("基準: {name}"),
            Language::ChineseSimplified => format!("基准: {name}"),
            Language::Spanish => format!("Origen: {name}"),
            Language::German => format!("Anker: {name}"),
        }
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

    pub fn theme_follow_system(&self) -> &'static str {
        self.pick([
            "시스템 설정 따르기",
            "Follow the system setting",
            "システム設定に従う",
            "跟随系统设置",
            "Seguir la configuración del sistema",
            "Systemeinstellung folgen",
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

    /// The local model refused the request because that address does not fit its
    /// kind (a decision model only answers `/v1/systemone`). Classification kept
    /// the rule results and the server was not started again.
    pub fn classify_wrong_endpoint(&self) -> &'static str {
        self.pick([
            "이 모델은 그 주소로 답할 수 없는 종류라서(결정 모델은 /v1/systemone), 서버를 다시 시작하지 않고 규칙으로 분류했습니다.",
            "This model cannot answer at that address (a decision model uses /v1/systemone), so the server was not restarted and the rules were used.",
            "このモデルはそのアドレスでは答えられない種類です（決定モデルは /v1/systemone）。サーバーは再起動せず、ルールで分類しました。",
            "此模型无法在该地址作答（决策模型使用 /v1/systemone），因此未重启服务器，并改用规则分类。",
            "Este modelo no puede responder en esa dirección (un modelo de decisión usa /v1/systemone), así que no se reinició el servidor y se usaron las reglas.",
            "Dieses Modell kann unter dieser Adresse nicht antworten (ein Entscheidungsmodell nutzt /v1/systemone). Der Server wurde nicht neu gestartet, und es wurden die Regeln verwendet.",
        ])
    }

    /// The purpose name on the install list.
    pub fn purpose_name(&self, role: Role) -> &'static str {
        match role {
            Role::Classify => self.pick([
                "분류",
                "Classification",
                "分類",
                "分类",
                "Clasificación",
                "Klassifikation",
            ]),
            Role::Vision => self.pick([
                "이미지 이해",
                "Image understanding",
                "画像の理解",
                "图像理解",
                "Comprensión de imágenes",
                "Bildverstehen",
            ]),
            Role::Script => self.pick([
                "스크립트 생성",
                "Script generation",
                "スクリプト生成",
                "脚本生成",
                "Generación de scripts",
                "Skripterzeugung",
            ]),
            Role::Embed => self.pick([
                "의미 검색",
                "Meaning search",
                "意味検索",
                "语义搜索",
                "Búsqueda por significado",
                "Bedeutungssuche",
            ]),
            Role::Extract => self.pick([
                "검색 질문 이해",
                "Question reading",
                "質問の読み取り",
                "问题理解",
                "Lectura de la pregunta",
                "Fragenlesen",
            ]),
        }
    }

    /// One line under the purpose name.
    pub fn purpose_blurb(&self, role: Role) -> &'static str {
        match role {
            Role::Classify => self.pick([
                "파일을 폴더로 나눕니다",
                "Sorts files into folders",
                "ファイルをフォルダーに分けます",
                "把文件分到文件夹",
                "Ordena los archivos en carpetas",
                "Sortiert Dateien in Ordner",
            ]),
            Role::Vision => self.pick([
                "그림이 무엇인지 읽습니다",
                "Reads what a picture shows",
                "絵が何かを読みます",
                "读出图片里是什么",
                "Lee lo que muestra una imagen",
                "Liest, was ein Bild zeigt",
            ]),
            Role::Script => self.pick([
                "정리 작업을 스크립트로 만듭니다",
                "Writes a script for the tidy-up",
                "整理作業をスクリプトにします",
                "把整理工作写成脚本",
                "Escribe un script para ordenar",
                "Schreibt ein Skript fürs Aufräumen",
            ]),
            Role::Embed => self.pick([
                "내용의 뜻으로 찾습니다",
                "Finds files by what they mean",
                "内容の意味で探します",
                "按内容的意思查找",
                "Busca por el significado del contenido",
                "Findet Dateien nach ihrer Bedeutung",
            ]),
            Role::Extract => self.pick([
                "질문을 검색 조건으로 읽습니다",
                "Reads a question into search filters",
                "質問を検索条件として読みます",
                "把问题读成搜索条件",
                "Lee la pregunta como filtros de búsqueda",
                "Liest eine Frage als Suchfilter",
            ]),
        }
    }

    /// The short kind badge on a model row.
    pub fn kind_badge(&self, kind: ModelKind) -> &'static str {
        match kind {
            ModelKind::Decision => self.pick([
                "결정",
                "Decision",
                "決定",
                "决策",
                "Decisión",
                "Entscheidung",
            ]),
            ModelKind::Generation => {
                self.pick(["생성", "Generate", "生成", "生成式", "Generar", "Erzeugen"])
            }
            ModelKind::VisionGeneration => {
                self.pick(["비전", "Vision", "画像", "视觉", "Visión", "Sehen"])
            }
            ModelKind::Embedding => self.pick([
                "임베딩",
                "Embed",
                "埋込み",
                "嵌入",
                "Incrustar",
                "Einbetten",
            ]),
        }
    }

    pub fn use_model_label(&self) -> &'static str {
        self.pick([
            "사용할 모델",
            "Model to use",
            "使うモデル",
            "要使用的模型",
            "Modelo a usar",
            "Zu nutzendes Modell",
        ])
    }

    pub fn install_needed(&self) -> &'static str {
        self.pick([
            "설치 필요",
            "Install one to use it",
            "使うにはインストール",
            "需要安装后才能使用",
            "Hay que instalarlo para usarlo",
            "Zum Nutzen zuerst installieren",
        ])
    }

    pub fn see_images_toggle(&self) -> &'static str {
        self.pick([
            "이미지도 보기",
            "Also look at images",
            "画像も見る",
            "同时查看图片",
            "Mirar también las imágenes",
            "Bilder mit ansehen",
        ])
    }

    pub fn see_images_missing(&self) -> &'static str {
        self.pick([
            "이미지 부품이 없어 그림은 보지 못합니다. 설치하면 분류할 때 그림도 봅니다.",
            "The image part is missing, so pictures are not seen. Install it to let classification look at pictures.",
            "画像部品がないため、絵は見ません。インストールすると分類時に絵も見ます。",
            "缺少图像部件，因此不会看图片。安装后分类时也会看图片。",
            "Falta la parte de imagen, así que no se ven las imágenes. Instálala para que la clasificación también las mire.",
            "Der Bildteil fehlt, daher werden Bilder nicht angesehen. Installieren Sie ihn, damit die Klassifikation Bilder mit ansieht.",
        ])
    }

    pub fn see_images_ready(&self) -> &'static str {
        self.pick([
            "이미지 부품이 설치되어 있어 분류할 때 그림도 봅니다.",
            "The image part is installed, so classification can look at pictures.",
            "画像部品がインストール済みで、分類時に絵も見ます。",
            "图像部件已安装，分类时也会看图片。",
            "La parte de imagen está instalada, así que la clasificación puede mirar las imágenes.",
            "Der Bildteil ist installiert, daher kann die Klassifikation Bilder ansehen.",
        ])
    }

    pub fn shared_model_file(&self) -> &'static str {
        self.pick([
            "이미지 부품은 d1과 같은 모델 파일을 씁니다",
            "The image part uses the same model file as d1",
            "画像部品は d1 と同じモデルファイルを使います",
            "图像部件与 d1 共用同一模型文件",
            "La parte de imagen usa el mismo archivo de modelo que d1",
            "Der Bildteil nutzt dieselbe Modelldatei wie d1",
        ])
    }

    pub fn edit_own_model(&self) -> &'static str {
        self.pick([
            "사용자 모델은 검색 설정에서 편집합니다",
            "Edit your own model in the search settings",
            "自分のモデルは検索設定で編集します",
            "在搜索设置中编辑自有模型",
            "Edite su propio modelo en los ajustes de búsqueda",
            "Das eigene Modell wird in den Sucheinstellungen bearbeitet",
        ])
    }

    pub fn own_model_row(&self) -> &'static str {
        self.pick([
            "사용자 모델",
            "Your model",
            "自分のモデル",
            "自有模型",
            "Su modelo",
            "Eigenes Modell",
        ])
    }

    pub fn rules_only_short(&self) -> &'static str {
        self.pick([
            "규칙만으로 동작",
            "Rules only",
            "ルールのみで動作",
            "仅按规则运行",
            "Solo con reglas",
            "Nur mit Regeln",
        ])
    }

    pub fn nothing_installed(&self) -> &'static str {
        self.pick([
            "설치 안 됨",
            "Nothing installed",
            "未インストール",
            "尚未安装",
            "Nada instalado",
            "Nichts installiert",
        ])
    }

    /// `{n}` and `{name}` are replaced by the caller.
    pub fn installed_using(&self) -> &'static str {
        self.pick([
            "{n}개 설치 · 사용: {name}",
            "{n} installed · using {name}",
            "{n}件インストール · 使用: {name}",
            "已安装 {n} 个 · 使用：{name}",
            "{n} instalados · en uso: {name}",
            "{n} installiert · aktiv: {name}",
        ])
    }

    pub fn installed_count(&self) -> &'static str {
        self.pick([
            "{n}개 설치",
            "{n} installed",
            "{n}件インストール",
            "已安装 {n} 个",
            "{n} instalados",
            "{n} installiert",
        ])
    }

    pub fn remove_switches(&self) -> &'static str {
        self.pick([
            "‘{purpose}’에서 쓰는 중입니다. 제거하면 다음은 ‘{next}’입니다.",
            "In use for {purpose}. After removal, {next} is used.",
            "「{purpose}」で使用中です。削除すると次は「{next}」です。",
            "正用于“{purpose}”。移除后将改用“{next}”。",
            "En uso para {purpose}. Tras quitarlo se usará {next}.",
            "Wird für {purpose} genutzt. Danach wird {next} verwendet.",
        ])
    }

    pub fn remove_rules_only(&self) -> &'static str {
        self.pick([
            "‘{purpose}’에서 쓰는 중입니다. 제거하면 규칙만으로 동작합니다.",
            "In use for {purpose}. After removal it runs on rules only.",
            "「{purpose}」で使用中です。削除するとルールだけで動きます。",
            "正用于“{purpose}”。移除后将只按规则运行。",
            "En uso para {purpose}. Tras quitarlo funcionará solo con reglas.",
            "Wird für {purpose} genutzt. Danach läuft es nur mit Regeln.",
        ])
    }

    pub fn remove_no_model(&self) -> &'static str {
        self.pick([
            "‘{purpose}’에서 쓰는 중입니다. 제거하면 쓸 모델이 없습니다.",
            "In use for {purpose}. After removal no model is left.",
            "「{purpose}」で使用中です。削除すると使えるモデルがありません。",
            "正用于“{purpose}”。移除后将没有可用模型。",
            "En uso para {purpose}. Tras quitarlo no quedará ningún modelo.",
            "Wird für {purpose} genutzt. Danach ist kein Modell mehr da.",
        ])
    }

    /// Every new install-list sentence, in a stable order, for the translation test.
    pub fn install_group_phrases(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        for role in Role::ALL {
            v.push(self.purpose_name(role));
            v.push(self.purpose_blurb(role));
        }
        for kind in [
            ModelKind::Decision,
            ModelKind::Generation,
            ModelKind::VisionGeneration,
            ModelKind::Embedding,
        ] {
            v.push(self.kind_badge(kind));
        }
        v.extend([
            self.use_model_label(),
            self.install_needed(),
            self.see_images_toggle(),
            self.see_images_missing(),
            self.see_images_ready(),
            self.shared_model_file(),
            self.edit_own_model(),
            self.own_model_row(),
            self.rules_only_short(),
            self.nothing_installed(),
            self.installed_using(),
            self.installed_count(),
            self.remove_switches(),
            self.remove_rules_only(),
            self.remove_no_model(),
        ]);
        v
    }

    pub fn ffmpeg_missing(&self) -> &'static str {
        self.pick([
            "동영상을 미리 보려면 FFmpeg가 필요합니다.",
            "FFmpeg is needed to preview this video.",
            "この動画をプレビューするには FFmpeg が必要です。",
            "预览此视频需要 FFmpeg。",
            "Hace falta FFmpeg para previsualizar este vídeo.",
            "Für die Videovorschau wird FFmpeg benötigt.",
        ])
    }

    pub fn ffmpeg_offer(&self) -> &'static str {
        self.pick([
            "FFmpeg를 받아 설치할까요? 받지 않으면 이 동영상은 재생되지 않습니다.",
            "Download and install FFmpeg? This video will not play without it.",
            "FFmpeg をダウンロードしてインストールしますか? なければこの動画は再生できません。",
            "要下载并安装 FFmpeg 吗？没有它就无法播放此视频。",
            "¿Descargar e instalar FFmpeg? Sin él este vídeo no se reproduce.",
            "FFmpeg herunterladen und installieren? Ohne es wird dieses Video nicht abgespielt.",
        ])
    }

    pub fn ffmpeg_size_free(&self) -> &'static str {
        self.pick([
            "받을 크기 {} · 필요한 공간 {} · 남은 공간 {}",
            "Download size {} · Space needed {} · Free space {}",
            "ダウンロードサイズ {} · 必要な容量 {} · 空き容量 {}",
            "下载大小 {} · 所需空间 {} · 剩余空间 {}",
            "Tamaño de la descarga {} · Espacio necesario {} · Espacio libre {}",
            "Downloadgröße {} · Benötigter Speicher {} · Freier Speicher {}",
        ])
    }

    pub fn ffmpeg_no_space(&self) -> &'static str {
        self.pick([
            "디스크 공간이 부족해서 받기를 시작하지 않습니다.",
            "There is not enough free space, so the download will not start.",
            "空き容量が足りないため、ダウンロードを開始しません。",
            "剩余空间不足，因此不会开始下载。",
            "No hay espacio libre suficiente, así que la descarga no empieza.",
            "Es ist nicht genug Speicher frei, daher startet der Download nicht.",
        ])
    }

    pub fn ffmpeg_disk(&self) -> &'static str {
        self.pick([
            "받는 도중 디스크가 가득 찼습니다. 받은 일부는 남겨 두었습니다.",
            "The disk filled up during the download. The partial file was kept.",
            "ダウンロード中にディスクがいっぱいになりました。受信済みの一部は残してあります。",
            "下载过程中磁盘已满。已保留部分文件。",
            "El disco se llenó durante la descarga. Se conservó el archivo parcial.",
            "Der Datenträger wurde während des Downloads voll. Die Teildatei blieb erhalten.",
        ])
    }

    pub fn ffmpeg_download(&self) -> &'static str {
        self.pick([
            "받기",
            "Download",
            "ダウンロード",
            "下载",
            "Descargar",
            "Herunterladen",
        ])
    }

    pub fn ffmpeg_later(&self) -> &'static str {
        self.pick([
            "나중에",
            "Not now",
            "今はしない",
            "以后再说",
            "Ahora no",
            "Nicht jetzt",
        ])
    }

    pub fn ffmpeg_cancel(&self) -> &'static str {
        self.pick([
            "취소",
            "Cancel",
            "キャンセル",
            "取消",
            "Cancelar",
            "Abbrechen",
        ])
    }

    pub fn ffmpeg_pause(&self) -> &'static str {
        self.pick(["일시 중지", "Pause", "一時停止", "暂停", "Pausar", "Pause"])
    }

    pub fn ffmpeg_paused(&self) -> &'static str {
        self.pick([
            "받기를 잠시 멈췄습니다. 받은 부분은 남아 있고, 이어서 받을 수 있습니다.",
            "The download is paused. What was received is kept, and it can continue.",
            "ダウンロードを一時停止しました。受信済みの部分は残っており、続きから受けられます。",
            "下载已暂停。已接收的部分会保留，可以继续下载。",
            "La descarga está en pausa. Lo recibido se conserva y se puede continuar.",
            "Der Download ist pausiert. Das Empfangene bleibt erhalten und kann fortgesetzt werden.",
        ])
    }

    pub fn ffmpeg_resume(&self) -> &'static str {
        self.pick([
            "이어서 받기",
            "Resume",
            "続きから受信",
            "继续下载",
            "Continuar",
            "Fortsetzen",
        ])
    }

    pub fn ffmpeg_busy(&self) -> &'static str {
        self.pick([
            "다른 창에서 이미 FFmpeg를 받는 중입니다.",
            "Another window is already downloading FFmpeg.",
            "別のウィンドウがすでに FFmpeg をダウンロードしています。",
            "另一个窗口正在下载 FFmpeg。",
            "Otra ventana ya está descargando FFmpeg.",
            "Ein anderes Fenster lädt FFmpeg bereits herunter.",
        ])
    }

    pub fn ffmpeg_downloading(&self) -> &'static str {
        self.pick([
            "FFmpeg를 받는 중",
            "Downloading FFmpeg",
            "FFmpeg をダウンロード中",
            "正在下载 FFmpeg",
            "Descargando FFmpeg",
            "FFmpeg wird heruntergeladen",
        ])
    }

    pub fn ffmpeg_notice(&self) -> &'static str {
        self.pick([
            "FFmpeg {} 은(는) LGPL-3.0-or-later 입니다. 이 앱은 FFmpeg를 링크하지 않고 별도 프로그램으로 실행합니다. 출처: {}",
            "FFmpeg {} is LGPL-3.0-or-later. This app runs it as a separate program and does not link it. Source: {}",
            "FFmpeg {} は LGPL-3.0-or-later です。このアプリは FFmpeg をリンクせず、別プロセスとして実行します。入手元: {}",
            "FFmpeg {} 采用 LGPL-3.0-or-later。本应用不链接 FFmpeg，而是将其作为独立程序运行。来源：{}",
            "FFmpeg {} es LGPL-3.0-or-later. Esta aplicación lo ejecuta como un programa aparte y no lo enlaza. Origen: {}",
            "FFmpeg {} steht unter LGPL-3.0-or-later. Diese App startet es als eigenes Programm und verlinkt es nicht. Quelle: {}",
        ])
    }

    pub fn ffmpeg_network(&self) -> &'static str {
        self.pick([
            "FFmpeg를 받지 못했습니다. 네트워크 연결을 확인해 주세요.",
            "FFmpeg could not be downloaded. Check the network connection.",
            "FFmpeg をダウンロードできませんでした。ネットワーク接続を確認してください。",
            "未能下载 FFmpeg。请检查网络连接。",
            "No se pudo descargar FFmpeg. Comprueba la conexión de red.",
            "FFmpeg konnte nicht heruntergeladen werden. Prüfen Sie die Netzwerkverbindung.",
        ])
    }

    pub fn ffmpeg_hash(&self) -> &'static str {
        self.pick([
            "받은 파일의 SHA-256이 맞지 않아 설치하지 않고 지웠습니다.",
            "The SHA-256 of the download did not match, so the file was not installed and was deleted.",
            "ダウンロードの SHA-256 が一致しないため、インストールせず削除しました。",
            "下载文件的 SHA-256 不一致，因此未安装并已删除。",
            "El SHA-256 de la descarga no coincide, así que el archivo no se instaló y se eliminó.",
            "Die SHA-256-Prüfsumme stimmte nicht, daher wurde die Datei nicht installiert und gelöscht.",
        ])
    }

    pub fn ffmpeg_archive(&self) -> &'static str {
        self.pick([
            "받은 압축 파일에서 FFmpeg를 안전하게 꺼내지 못했습니다.",
            "FFmpeg could not be extracted safely from the archive.",
            "アーカイブから FFmpeg を安全に取り出せませんでした。",
            "无法从压缩包中安全取出 FFmpeg。",
            "No se pudo extraer FFmpeg del archivo de forma segura.",
            "FFmpeg konnte nicht sicher aus dem Archiv entpackt werden.",
        ])
    }

    pub fn ffmpeg_link(&self) -> &'static str {
        self.pick([
            "FFmpeg 경로가 링크라서 사용하지 않습니다.",
            "The FFmpeg path is a link, so it will not be used.",
            "FFmpeg のパスがリンクのため使用しません。",
            "FFmpeg 路径是链接，因此不会使用。",
            "La ruta de FFmpeg es un enlace, así que no se usará.",
            "Der FFmpeg-Pfad ist ein Link und wird nicht verwendet.",
        ])
    }

    pub fn ffmpeg_no_build(&self) -> &'static str {
        self.pick([
            "이 플랫폼용으로 고정된 FFmpeg 빌드가 없습니다. 실행 파일 옆에 직접 둘 수 있습니다.",
            "There is no pinned FFmpeg build for this platform. You can place the executable next to this app.",
            "このプラットフォーム向けに固定された FFmpeg ビルドはありません。実行ファイルの横に置けます。",
            "没有适用于此平台的固定 FFmpeg 构建。可以将可执行文件放在本应用旁边。",
            "No hay una compilación fijada de FFmpeg para esta plataforma. Puedes colocar el ejecutable junto a esta aplicación.",
            "Für diese Plattform gibt es keinen festgelegten FFmpeg-Build. Die Programmdatei kann neben dieser App liegen.",
        ])
    }

    pub fn speaker_failed(&self) -> &'static str {
        self.pick([
            "소리를 재생하지 못했습니다.",
            "The sound could not be played.",
            "音声を再生できませんでした。",
            "无法播放声音。",
            "No se pudo reproducir el sonido.",
            "Der Ton konnte nicht wiedergegeben werden.",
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

    fn report_with_decoy(path: &str, os: &str) -> crate::fs_engine::CopyReport {
        let io_err = std::io::Error::other(os);
        let mut report =
            crate::fs_engine::CopyReport::create_for_test(std::path::Path::new(path), &io_err);
        // The display text is not what the translation reads. A split of this
        // text would put part of the sentence into the path, or the reverse.
        report.set_text(format!("Failed to create decoy: path: {os}"));
        report
    }

    #[test]
    fn a_colon_in_a_create_path_stays_with_the_path() {
        let path = "/tmp/blocked: side";
        let os = "File exists (os error 17)";
        let report = report_with_decoy(path, os);
        let (got_path, got_os) = report.failed_create().unwrap();
        assert_eq!(got_path, path);
        assert_eq!(got_os, os);
        for lang in ALL {
            let i18n = I18n::new(lang);
            let text = i18n.copy_error(&report);
            let phrase = i18n.failed_to_create(path);
            assert_eq!(text, format!("{phrase}: {os}"), "{lang:?} {text}");
            assert!(!text.contains("decoy"), "{text}");
        }
    }

    #[test]
    fn a_colon_in_the_os_sentence_stays_with_the_sentence() {
        let path = "/tmp/blocked";
        let sentences = [
            "Too many references: cannot splice",
            "Logon failure: the user has not been granted the requested logon type at this computer.",
        ];
        for os in sentences {
            let report = report_with_decoy(path, os);
            let (got_path, got_os) = report.failed_create().unwrap();
            assert_eq!(got_path, path);
            assert_eq!(got_os, os);
            for lang in ALL {
                let i18n = I18n::new(lang);
                let text = i18n.copy_error(&report);
                let phrase = i18n.failed_to_create(path);
                assert_eq!(text, format!("{phrase}: {os}"), "{lang:?} {text}");
                assert!(!text.contains("decoy"), "{text}");
            }
        }
    }

    /// A failed lock refresh keeps the path and the operating-system sentence
    /// in separate fields. Splitting the display text on `: ` would put the
    /// colon in the path, or the colon in the sentence, on the wrong side.
    /// Korean (and the other five languages) use the stored fields.
    #[test]
    fn a_lock_refresh_keeps_a_colon_with_its_side() {
        let path = "/tmp/blocked: side.lock";
        let os = "lock time: extra";
        let err = std::io::Error::other(os);
        let mut report =
            crate::fs_engine::CopyReport::refresh_lock_for_test(std::path::Path::new(path), &err);
        report.set_text("Failed to refresh the link copy lock decoy: path: lock time: extra");
        let (got_path, got_os) = report.failed_refresh_lock().unwrap();
        assert_eq!(got_path, path);
        assert_eq!(got_os, os);
        for lang in ALL {
            let i18n = I18n::new(lang);
            let text = i18n.copy_error(&report);
            let phrase = i18n.failed_to_refresh_lock(path);
            assert_eq!(text, format!("{phrase}: {os}"), "{lang:?} {text}");
            assert!(!text.contains("decoy"), "{text}");
        }
        let korean = I18n::new(Language::Korean).copy_error(&report);
        assert!(
            korean.starts_with("링크 복사 락 시간을 고치지 못했습니다:"),
            "{korean}"
        );
        assert!(!korean.contains("Failed to refresh"), "{korean}");
        assert!(korean.contains(path), "{korean}");
        assert!(korean.ends_with(os), "{korean}");
    }

    #[test]
    fn the_wrong_endpoint_note_is_distinct_in_every_language() {
        let notes: Vec<&str> = ALL
            .iter()
            .map(|l| I18n::new(*l).classify_wrong_endpoint())
            .collect();
        for note in &notes {
            assert!(note.contains("/v1/systemone"), "{note}");
            assert!(note.len() > 20, "{note}");
        }
        for (i, a) in notes.iter().enumerate() {
            for b in &notes[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn pick_follows_the_language_order() {
        let texts = ["ko", "en", "ja", "zh", "es", "de"];
        let got: Vec<_> = ALL.iter().map(|l| I18n::new(*l).pick(texts)).collect();
        assert_eq!(got, texts);
    }

    #[test]
    fn ai_panel_lines_carry_their_numbers_in_every_language() {
        for lang in ALL {
            let i = I18n::new(lang);
            let line = i.ai_context_line("/tmp/zz", 7);
            assert!(
                line.contains("/tmp/zz") && line.contains('7'),
                "{lang:?}: {line}"
            );
            assert!(i.ai_disconnected(42).contains("42"), "{lang:?}");
            assert!(i.dlg_delete_question(3).contains('3'), "{lang:?}");
            assert!(i.status_deleted(5).contains('5'), "{lang:?}");
            assert!(i.status_created("/a/b").contains("/a/b"), "{lang:?}");
            assert!(i.dlg_location("/a").contains("/a"), "{lang:?}");
            assert!(i.status_synced(4).contains('4') && i.status_split(6).contains('6'));
            assert!(i.tool_size("9 KB").contains("9 KB"), "{lang:?}");
        }
    }

    /// The delete-dialog sentences are the words on screen, not just distinct
    /// from each other.
    #[test]
    fn delete_dialog_sentences_are_pinned_in_every_language() {
        let gone = [
            "이미 없어서 지우지 않았습니다",
            "Nothing was deleted because they are already gone",
            "すでにないため、削除しませんでした",
            "已经不存在，因此未删除",
            "No se eliminó nada porque ya no estaban",
            "Nichts gelöscht, weil sie schon weg waren",
        ];
        let marks = [
            "이미 없음",
            "already gone",
            "すでにありません",
            "已不存在",
            "ya no está",
            "schon weg",
        ];
        let left = [
            "목록에서 빠져서 지우지 않았습니다",
            "Nothing was deleted because they left the list",
            "一覧から外れたため、削除しませんでした",
            "已不在列表中，因此未删除",
            "No se eliminó nada porque ya no están en la lista",
            "Nichts gelöscht, weil sie nicht mehr in der Liste stehen",
        ];
        let hidden = [
            "… +5 (이미 없음 2)",
            "… +5 (2 already gone)",
            "… +5 (すでにありません 2)",
            "… +5 (已不存在 2)",
            "… +5 (2 ya no están)",
            "… +5 (2 schon weg)",
        ];
        let failed = [
            "항목 4개를 지우지 못했습니다",
            "Could not delete 4 item(s)",
            "4 件を削除できませんでした",
            "未能删除 4 项",
            "No se pudieron eliminar 4 elemento(s)",
            "4 Element(e) konnten nicht gelöscht werden",
        ];
        let partial = [
            "항목 3개를 삭제했고, 2개는 지우지 못했습니다",
            "Deleted 3 item(s), could not delete 2",
            "3 件を削除し、2 件は削除できませんでした",
            "已删除 3 项，未能删除 2 项",
            "3 elemento(s) eliminados, 2 no se pudieron eliminar",
            "3 Element(e) gelöscht, 2 konnten nicht gelöscht werden",
        ];
        for (index, lang) in ALL.iter().enumerate() {
            let i18n = I18n::new(*lang);
            assert_eq!(i18n.delete_already_gone(), gone[index], "{lang:?}");
            assert_eq!(i18n.delete_already_missing(), marks[index], "{lang:?}");
            assert_eq!(i18n.delete_no_longer_listed(), left[index], "{lang:?}");
            assert_eq!(i18n.delete_hidden_rest(5, 2), hidden[index], "{lang:?}");
            assert_eq!(i18n.delete_hidden_rest(5, 0), "… +5", "{lang:?}");
            assert_eq!(i18n.status_delete_failed(4), failed[index], "{lang:?}");
            assert_eq!(i18n.status_delete_partial(3, 2), partial[index], "{lang:?}");
            assert!(failed[index].contains('4'), "{lang:?}");
            assert!(
                partial[index].contains('3') && partial[index].contains('2'),
                "{lang:?}"
            );
            assert_ne!(gone[index], i18n.status_deleted(0), "{lang:?}");
            assert_ne!(gone[index], i18n.dlg_delete_question(0), "{lang:?}");
            assert_ne!(left[index], i18n.status_deleted(0), "{lang:?}");
            assert_ne!(left[index], gone[index], "{lang:?}");
            assert_ne!(marks[index], gone[index], "{lang:?}");
            assert_ne!(failed[index], i18n.status_deleted(0), "{lang:?}");
            assert_ne!(failed[index], i18n.status_deleted(4), "{lang:?}");
            assert_ne!(partial[index], i18n.status_deleted(0), "{lang:?}");
            assert_ne!(partial[index], failed[index], "{lang:?}");
            assert_ne!(partial[index], gone[index], "{lang:?}");
            assert_ne!(partial[index], left[index], "{lang:?}");
        }
        assert_eq!(
            I18n::new(Language::Spanish).delete_hidden_rest(5, 1),
            "… +5 (1 ya no está)"
        );
    }

    /// The conflict result keeps the old Korean and English sentences, and every
    /// language names how many items changed while the dialog was open.
    #[test]
    fn conflict_notices_name_a_change_in_every_language() {
        let resolved = [
            "✅ 3건의 파일 이름 충돌을 처리했습니다.",
            "✅ Resolved 3 file conflicts.",
            "✅ 3 件のファイル名の衝突を処理しました。",
            "✅ 已处理 3 个文件名冲突。",
            "✅ Se resolvieron 3 conflicto(s) de nombre.",
            "✅ 3 Namenskonflikt(e) wurden verarbeitet.",
        ];
        let partial = [
            "⚠ 1건의 충돌을 처리했습니다. 처리하지 못한 파일: a.txt",
            "⚠ Resolved 1 file conflicts. Could not finish: a.txt",
            "⚠ 1 件の衝突を処理しました。処理できなかったファイル: a.txt",
            "⚠ 已处理 1 个冲突。未能完成的文件: a.txt",
            "⚠ Se resolvieron 1 conflicto(s). No se pudo terminar: a.txt",
            "⚠ 1 Konflikt(e) verarbeitet. Nicht abgeschlossen: a.txt",
        ];
        let changed = [
            "바뀌어서 건너뛴 항목 2개",
            "Skipped 2 item(s) that changed",
            "変わったためスキップした項目 2 件",
            "因已改变而跳过 2 项",
            "2 elemento(s) omitidos porque cambiaron",
            "2 Element(e) übersprungen, weil sie sich geändert haben",
        ];
        let unidentified = [
            "파일 ID를 확인할 수 없어 건너뛴 항목 2개",
            "Skipped 2 item(s) whose file id could not be confirmed",
            "ファイル ID を確認できないためスキップした項目 2 件",
            "因无法确认文件 ID 而跳过 2 项",
            "2 elemento(s) omitidos porque no se pudo confirmar el id de archivo",
            "2 Element(e) übersprungen, weil die Datei-ID nicht bestätigt werden konnte",
        ];
        let outside = [
            "폴더 밖이라 덮어쓰지 않은 항목 1건",
            "Left 1 overwrite(s) unchanged because they are outside this window's folder, or the folder changed",
            "フォルダーの外、またはフォルダーが変わったため上書きしなかった項目 1 件",
            "因在此窗口文件夹外或文件夹已改变而未覆盖 1 项",
            "1 sobrescritura(s) sin cambiar porque están fuera de la carpeta de esta ventana, o la carpeta cambió",
            "1 Überschreibung(en) unverändert gelassen, weil sie außerhalb des Ordners dieses Fensters liegen oder der Ordner sich geändert hat",
        ];
        let through_link = [
            "링크를 거친 경로라 덮어쓰지 않은 항목 1건",
            "Left 1 overwrite(s) unchanged because the path goes through a link",
            "リンクを経由する経路のため上書きしなかった項目 1 件",
            "因路径经过链接而未覆盖 1 项",
            "1 sobrescritura(s) sin cambiar porque la ruta pasa por un enlace",
            "1 Überschreibung(en) unverändert gelassen, weil der Pfad über einen Link führt",
        ];
        for (index, lang) in ALL.iter().enumerate() {
            let i18n = I18n::new(*lang);
            assert_eq!(
                i18n.status_conflicts_resolved(3),
                resolved[index],
                "{lang:?}"
            );
            assert_eq!(
                i18n.status_conflicts_partial(1, "a.txt"),
                partial[index],
                "{lang:?}"
            );
            assert_eq!(i18n.status_conflicts_changed(2), changed[index], "{lang:?}");
            assert_eq!(
                i18n.status_conflicts_unidentified(2),
                unidentified[index],
                "{lang:?}"
            );
            assert_eq!(
                i18n.status_conflicts_outside_pin(1),
                outside[index],
                "{lang:?}"
            );
            assert_eq!(
                i18n.status_conflicts_through_link(1),
                through_link[index],
                "{lang:?}"
            );
            assert!(changed[index].contains('2'), "{lang:?}");
            assert!(unidentified[index].contains('2'), "{lang:?}");
            assert_ne!(changed[index], resolved[index], "{lang:?}");
            assert_ne!(unidentified[index], changed[index], "{lang:?}");
        }
        for (i, a) in changed.iter().enumerate() {
            for b in &changed[i + 1..] {
                assert_ne!(a, b);
            }
        }
        for (i, a) in unidentified.iter().enumerate() {
            for b in &unidentified[i + 1..] {
                assert_ne!(a, b);
            }
        }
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

    #[test]
    fn the_screen_reader_notice_names_paths_and_the_bus_in_every_language() {
        for lang in ALL {
            let text = I18n::new(lang).screen_reader_notice();
            assert!(text.contains("AT-SPI"), "{lang:?}: {text}");
            assert!(text.contains("UIA"), "{lang:?}: {text}");
            assert!(text.contains("AccessKit"), "{lang:?}: {text}");
        }
        // Not only "while a screen reader is on": Linux follows the desktop
        // setting, Windows follows any UIA client, and search and AI text
        // are exposed too (히나타, PR #38).
        let marks: &[(Language, &[&str])] = &[
            (
                Language::Korean,
                &[
                    "파일 경로",
                    "미리보기",
                    "검색",
                    "AI",
                    "접근성 설정",
                    "클라이언트",
                ],
            ),
            (
                Language::English,
                &[
                    "file paths",
                    "preview",
                    "search text",
                    "AI panel",
                    "desktop accessibility setting",
                    "client that attaches",
                ],
            ),
            (
                Language::Japanese,
                &[
                    "パス",
                    "プレビュー",
                    "検索",
                    "AI",
                    "アクセシビリティ設定",
                    "クライアントが接続",
                ],
            ),
            (
                Language::ChineseSimplified,
                &["文件路径", "预览", "搜索", "AI", "无障碍设置", "客户端"],
            ),
            (
                Language::Spanish,
                &[
                    "rutas",
                    "vista previa",
                    "búsqueda",
                    "panel de IA",
                    "accesibilidad del escritorio",
                    "cliente de UIA",
                ],
            ),
            (
                Language::German,
                &[
                    "Dateipfade",
                    "Vorschauinhalte",
                    "Suchtext",
                    "KI-Bereich",
                    "Barrierefreiheit",
                    "UIA-Client",
                ],
            ),
        ];
        for (lang, words) in marks {
            let text = I18n::new(*lang).screen_reader_notice();
            for word in *words {
                assert!(text.contains(word), "{lang:?} missing {word}: {text}");
            }
        }
        let ko = I18n::new(Language::Korean).screen_reader_notice();
        let en = I18n::new(Language::English).screen_reader_notice();
        assert_ne!(ko, en);
        assert_eq!(
            I18n::new(Language::German).root_folder(),
            "Stammverzeichnis"
        );
    }

    #[test]
    fn notices_lines_name_libraries_and_the_rust_licence_file() {
        let libraries = [
            "라이브러리",
            "libraries",
            "ライブラリ",
            "库",
            "bibliotecas",
            "Bibliotheken",
        ];
        for (lang, word) in ALL.into_iter().zip(libraries) {
            let i = I18n::new(lang);
            assert!(i.notices_intro().contains(word), "{lang:?}");
            assert!(
                i.notices_crates_line()
                    .ends_with(crate::notices::RUST_LICENSES_FILE),
                "{lang:?}"
            );
            assert!(i.notices_rust_count(339).contains("339"), "{lang:?}");
        }
    }

    /// The range-selection status line is translated, and it names the anchor file.
    #[test]
    fn selection_status_is_in_six_languages() {
        let hints: Vec<_> = ALL
            .iter()
            .map(|lang| I18n::new(*lang).selection_keys_hint().to_string())
            .collect();
        for hint in &hints {
            assert!(!hint.trim().is_empty());
        }
        for (i, hint) in hints.iter().enumerate() {
            for other in &hints[i + 1..] {
                assert_ne!(hint, other);
            }
        }
        let lines: Vec<_> = ALL
            .iter()
            .map(|lang| I18n::new(*lang).selection_anchor("a.txt"))
            .collect();
        for line in &lines {
            assert!(line.contains("a.txt"), "{line}");
        }
        for (i, line) in lines.iter().enumerate() {
            for other in &lines[i + 1..] {
                assert_ne!(line, other);
            }
        }
    }

    /// Every rename refusal is told in all six languages.
    #[test]
    fn rename_errors_are_in_six_languages() {
        use crate::fs_engine::RenameError as E;
        for e in [
            E::EmptyName,
            E::DotName,
            E::HasSeparator,
            E::Exists,
            E::Failed("denied".into()),
        ] {
            let texts: Vec<_> = ALL.iter().map(|l| I18n::new(*l).rename_error(&e)).collect();
            for (i, a) in texts.iter().enumerate() {
                assert!(!a.trim().is_empty());
                for b in &texts[i + 1..] {
                    assert_ne!(a, b, "{e:?}");
                }
            }
        }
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
            I18n::preview_none_selected,
            I18n::preview_type,
            I18n::preview_modified_short,
            I18n::preview_path,
            I18n::preview_file_info,
            I18n::preview_folders,
            I18n::preview_files,
            I18n::preview_prev_page,
            I18n::preview_next_page,
            I18n::preview_pause,
            I18n::preview_play,
            I18n::preview_stop,
            I18n::preview_open_player,
            I18n::preview_find,
            I18n::preview_edit,
            I18n::preview_save,
            I18n::preview_saved,
            I18n::preview_unavailable,
            I18n::preview_no_page_text,
            I18n::preview_refused_link,
            I18n::preview_file_unopenable,
            I18n::preview_xz_no_decoder,
            I18n::preview_animated_webp,
            I18n::preview_pdf_version,
            I18n::preview_archive_items,
            I18n::preview_hex_head,
            I18n::preview_line_count,
            I18n::preview_media_rate,
            I18n::preview_saved_name,
            I18n::preview_media_video,
            I18n::preview_media_audio,
            I18n::preview_media_stream,
            I18n::preview_media_flac,
            I18n::preview_media_mpeg,
            I18n::preview_media_wave,
            I18n::preview_media_mp4,
            I18n::preview_media_id3,
            I18n::preview_pdf_page_empty,
            I18n::preview_pdf_page,
            I18n::preview_pdf_unreadable,
            I18n::preview_pdf_document,
            I18n::search_in_folder,
            I18n::status_items,
            I18n::status_selected,
            I18n::selection_keys_hint,
            I18n::status_delete_tab_missing,
            I18n::mode_explorer,
            I18n::mode_commander,
            I18n::theme_light,
            I18n::theme_dark,
            I18n::theme_toggle,
            I18n::theme_follow_system,
            I18n::notices_rust_title,
        ];
        for f in all {
            let texts: Vec<_> = ALL.iter().map(|l| f(&I18n::new(*l))).collect();
            assert!(texts.iter().all(|t| !t.trim().is_empty()), "{texts:?}");
            assert_ne!(texts[0], texts[1], "{texts:?}");
        }
    }

    /// The body of `fn name` in `src`: from its line to the next item at the same indent.
    fn fn_body<'a>(src: &'a str, name: &str) -> &'a str {
        let start = src
            .find(&format!("fn {name}("))
            .unwrap_or_else(|| panic!("fn {name} not found"));
        let line = src[..start].rfind('\n').map_or(0, |i| i + 1);
        let indent = &src[line..start];
        let indent = &indent[..indent.len() - indent.trim_start().len()];
        let end = src[start..]
            .find(&format!("\n{indent}}}\n"))
            .map_or(src.len(), |i| start + i);
        &src[start..end]
    }

    /// The screens Elektro asked for in six languages (menu bar, theme editor, the
    /// classify window's tabs and the AI panel's review) keep no Korean/English-only
    /// labels: a new one has to go through `pick` too.
    #[test]
    fn the_translated_screens_have_no_korean_english_only_labels() {
        // A Korean/English pair written inline, a pair picked by a `match` on
        // `is_ko`, or a menu, strategy or template name asked for in two languages.
        let only_two = regex::Regex::new(concat!(
            r#"if is_ko \{\s*("|format!|tpl\.)"#,
            r#"|match \([^)]*is_ko\)"#,
            r#"|\b(section|action|new_menu_builtin_action|act|strat|mode|dec|source)\.(label|description)\(is_ko\)"#,
            r#"|route_label\([^)]*is_ko\)"#,
            r#"|\btr\("#,
        ))
        .unwrap();
        let screens: &[(&str, &str, &[&str])] = &[
            (
                "app.rs",
                include_str!("app.rs"),
                &["render_top_menu_and_toolbar"],
            ),
            (
                "theme.rs",
                include_str!("theme.rs"),
                &[
                    "render_window",
                    "render_theme_tab",
                    "render_layout_tab",
                    "render_menubar_customizer_tab",
                    "render_json_tab",
                ],
            ),
            (
                "ai_needle3.rs",
                include_str!("ai_needle3.rs"),
                &[
                    "render_organize_tab",
                    "render_rename_tab",
                    "render_rename_steps",
                    "render_conflict_tab",
                    "render_image_names_bar",
                ],
            ),
            (
                "ai_runtime.rs",
                include_str!("ai_runtime.rs"),
                &[
                    "render_row_progress",
                    "render_consent",
                    "render_remove",
                    "render_feature_actions",
                ],
            ),
            (
                "ai_agent.rs",
                include_str!("ai_agent.rs"),
                &["render_panel"],
            ),
        ];
        for (file, src, names) in screens {
            for name in *names {
                let body = fn_body(src, name);
                assert!(body.contains("i18n.pick(["), "{file} {name}: no pick");
                let left: Vec<_> = only_two.find_iter(body).map(|m| m.start()).collect();
                assert!(left.is_empty(), "{file} {name}: {} left", left.len());
            }
        }
    }

    #[test]
    fn menu_items_strategies_and_templates_are_named_in_six_languages() {
        use crate::ai_needle3::{ConflictDecision, OrganizeStrategy, SmartRenameMode};
        use crate::ai_runtime::{
            builtin_agent_prompt_templates, builtin_conflict_templates, builtin_organize_templates,
            builtin_rename_templates,
        };
        use crate::config::{BuiltInMenuSection, ToolbarActionKind};

        let by_lang = |f: &dyn Fn(&I18n) -> Vec<&'static str>| -> Vec<Vec<&'static str>> {
            Language::all().iter().map(|l| f(&I18n::new(*l))).collect()
        };
        let sections = [
            BuiltInMenuSection::File,
            BuiltInMenuSection::Edit,
            BuiltInMenuSection::View,
            BuiltInMenuSection::Tools,
            BuiltInMenuSection::AiAgents,
            BuiltInMenuSection::Bookmarks,
            BuiltInMenuSection::Terminal,
            BuiltInMenuSection::Settings,
        ];
        let tables = [
            by_lang(&|i| {
                sections
                    .iter()
                    .flat_map(|s| [s.name(i), s.describe(i)])
                    .collect()
            }),
            by_lang(&|i| {
                ToolbarActionKind::all()
                    .iter()
                    .flat_map(|k| [k.name(i), k.describe(i)])
                    .collect()
            }),
            by_lang(&|i| {
                OrganizeStrategy::ALL
                    .iter()
                    .map(|s| s.name(i))
                    .chain(
                        [
                            SmartRenameMode::AutoClean,
                            SmartRenameMode::DateTaggedClean,
                            SmartRenameMode::SequentialNumbered,
                            SmartRenameMode::ImageContent,
                        ]
                        .iter()
                        .map(|m| m.name(i)),
                    )
                    .chain(
                        [
                            ConflictDecision::Skip,
                            ConflictDecision::OverwriteWithSource,
                            ConflictDecision::KeepBothWithSuffix,
                        ]
                        .iter()
                        .map(|d| d.name(i)),
                    )
                    .collect()
            }),
            by_lang(&|i| {
                let mut v = Vec::new();
                for t in builtin_organize_templates() {
                    v.extend([t.name(i), t.desc(i)]);
                }
                for t in builtin_rename_templates() {
                    v.extend([t.name(i), t.desc(i)]);
                }
                for t in builtin_conflict_templates() {
                    v.extend([t.name(i), t.desc(i)]);
                }
                for t in builtin_agent_prompt_templates() {
                    v.extend([t.badge(i), t.prompt(i)]);
                }
                v
            }),
        ];
        // Order of Language::all(): Korean, English, then the four others.
        for table in &tables {
            let (ko, en) = (&table[0], &table[1]);
            for other in &table[2..] {
                assert_eq!(other.len(), en.len());
                for ((o, e), k) in other.iter().zip(en).zip(ko) {
                    assert!(!o.trim().is_empty());
                    assert!(o != k || *e == "AI", "{e:?} shows Korean");
                }
            }
            // Japanese and Chinese never fall back to the English text.
            for lang in &table[2..4] {
                for (o, e) in lang.iter().zip(en) {
                    assert!(o != e || *e == "AI", "{e:?} is not translated");
                }
            }
        }
    }

    /// A kept link copy and a reclaim use different sentences in every language.
    #[test]
    fn link_copy_notices_are_distinct_in_every_language() {
        use crate::fs_engine::LinkCopyReclaim;
        let kept = [
            "링크 link-dir를 바꾸지 못했습니다. 복사본은 /tmp/staged에 남겨 두었고, 원래 대상은 real-dir입니다.",
            "Could not replace link link-dir. The copy was left at /tmp/staged. It pointed at real-dir.",
            "リンク link-dir を置き換えられませんでした。コピーは /tmp/staged に残しました。元の対象は real-dir です。",
            "未能替换链接 link-dir。副本留在 /tmp/staged，原目标是 real-dir。",
            "No se pudo sustituir el enlace link-dir. La copia quedó en /tmp/staged. Apuntaba a real-dir.",
            "Der Link link-dir konnte nicht ersetzt werden. Die Kopie bleibt unter /tmp/staged. Das Ziel war real-dir.",
        ];
        let restored = LinkCopyReclaim {
            restored: vec!["notes.txt".to_string()],
            aside: Vec::new(),
            failed: Vec::new(),
            legacy: Vec::new(),
        };
        let aside = LinkCopyReclaim {
            restored: Vec::new(),
            aside: vec![(
                "notes.txt".to_string(),
                "notes.txt.aifm-linkkept".to_string(),
            )],
            failed: Vec::new(),
            legacy: Vec::new(),
        };
        let lost = [
            "링크 link-dir로 복사를 끝내지 못했습니다. 임시 복사본이 사라져 링크는 그대로 두었습니다.",
            "Could not finish copying onto link link-dir. The temporary copy disappeared, so the link was left unchanged.",
            "リンク link-dir へのコピーを完了できませんでした。一時コピーが消えたため、リンクはそのままです。",
            "未能完成向链接 link-dir 的复制。临时副本已消失，链接保持原样。",
            "No se pudo terminar la copia sobre el enlace link-dir. La copia temporal desapareció, así que el enlace sigue igual.",
            "Das Kopieren auf den Link link-dir konnte nicht abgeschlossen werden. Die temporäre Kopie ist verschwunden, der Link bleibt unverändert.",
        ];
        let older = [
            "예전 임시 이름처럼 보여 그대로 두었습니다: .backup.aifm-linkcopy-2024",
            "Left a file that looks like an older temporary name: .backup.aifm-linkcopy-2024",
            "古い一時名に見えるファイルはそのままにしました: .backup.aifm-linkcopy-2024",
            "有文件看起来像旧的临时名，已保持原样: .backup.aifm-linkcopy-2024",
            "Se dejó un archivo que parece un nombre temporal antiguo: .backup.aifm-linkcopy-2024",
            "Eine Datei, die wie ein älterer temporärer Name aussieht, blieb liegen: .backup.aifm-linkcopy-2024",
        ];
        for (index, lang) in ALL.iter().enumerate() {
            let i18n = I18n::new(*lang);
            assert_eq!(
                i18n.status_link_copy_kept("/tmp/staged", "link-dir", "real-dir"),
                kept[index],
                "{lang:?}"
            );
            assert!(kept[index].contains("/tmp/staged"), "{lang:?}");
            assert!(kept[index].contains("link-dir"), "{lang:?}");
            assert!(kept[index].contains("real-dir"), "{lang:?}");
            let back = i18n.status_link_copy_reclaimed(&restored);
            let moved = i18n.status_link_copy_reclaimed(&aside);
            assert!(back.contains("notes.txt"), "{lang:?} {back}");
            assert!(
                moved.contains("notes.txt.aifm-linkkept"),
                "{lang:?} {moved}"
            );
            assert_ne!(back, moved, "{lang:?}");
            assert_ne!(back, kept[index], "{lang:?}");
            let failed = LinkCopyReclaim {
                restored: Vec::new(),
                aside: Vec::new(),
                failed: vec![".notes.txt.aifm-linkcopy-aifmv1-1-1-0".to_string()],
                legacy: Vec::new(),
            };
            let stuck = i18n.status_link_copy_reclaimed(&failed);
            assert!(
                stuck.contains(".notes.txt.aifm-linkcopy-aifmv1-1-1-0"),
                "{lang:?} {stuck}"
            );
            assert!(!back.contains("aifm-linkcopy"), "{lang:?} {back}");
            assert_eq!(
                i18n.status_link_copy_lost("link-dir"),
                lost[index],
                "{lang:?}"
            );
            let legacy = LinkCopyReclaim {
                restored: Vec::new(),
                aside: Vec::new(),
                failed: Vec::new(),
                legacy: vec![".backup.aifm-linkcopy-2024".to_string()],
            };
            assert_eq!(
                i18n.status_link_copy_reclaimed(&legacy),
                older[index],
                "{lang:?}"
            );
            assert_ne!(older[index], back, "{lang:?}");
        }
        for (i, a) in kept.iter().enumerate() {
            for b in &kept[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    /// Menu labels name the keys that actually perform them.
    #[test]
    fn clipboard_menus_name_the_keys_they_run() {
        for lang in Language::all() {
            let i18n = I18n::new(*lang);
            let ctrl = if *lang == Language::German {
                "Strg"
            } else {
                "Ctrl"
            };
            let copy = i18n.menu_copy();
            let cut = i18n.menu_cut();
            let paste = i18n.menu_paste();
            let copy_tab = i18n.menu_copy_to_other_tab();
            let move_tab = i18n.menu_move_to_other_tab();
            assert!(copy.contains("F5"), "{lang:?} {copy}");
            assert!(copy.contains(&format!("{ctrl}+C")), "{lang:?} {copy}");
            assert!(cut.contains("F6"), "{lang:?} {cut}");
            assert!(cut.contains(&format!("{ctrl}+X")), "{lang:?} {cut}");
            assert!(paste.contains(&format!("{ctrl}+V")), "{lang:?} {paste}");
            assert!(
                !paste.contains("F5") && !paste.contains("F6"),
                "{lang:?} {paste}"
            );
            assert!(
                copy_tab.contains(&format!("{ctrl}+F5")),
                "{lang:?} {copy_tab}"
            );
            assert!(
                move_tab.contains(&format!("{ctrl}+F6")),
                "{lang:?} {move_tab}"
            );
            assert!(i18n.fn_f5_copy().contains("F5"), "{lang:?}");
            assert!(i18n.fn_f6_cut().contains("F6"), "{lang:?}");
            assert!(!move_tab.contains("Rename") && !move_tab.contains("이름변경"));
            assert!(!move_tab.contains("Renombrar") && !move_tab.contains("Umbenennen"));
            assert!(!move_tab.contains("名前変更") && !move_tab.contains("重命名"));
        }
        let into_itself = [
            "폴더를 자기 자신이나 그 안에 있는 폴더로는 복사하거나 옮길 수 없습니다",
            "A folder cannot be copied or moved into itself or into a folder inside it",
            "フォルダーを自分自身やその中のフォルダーへコピー・移動することはできません",
            "不能将文件夹复制或移动到自身或其内部的文件夹",
            "No se puede copiar ni mover una carpeta a sí misma ni a una carpeta que está dentro",
            "Ein Ordner kann nicht in sich selbst oder in einen Unterordner kopiert oder verschoben werden",
        ];
        for (index, lang) in ALL.iter().enumerate() {
            assert_eq!(
                I18n::new(*lang).status_copy_into_itself(),
                into_itself[index],
                "{lang:?}"
            );
        }
    }

    /// Every “resolve for me” phrase is filled in for all six languages, and
    /// the counted notices include the count.
    #[test]
    fn conflict_auto_phrases_are_filled_in_every_language() {
        let mut buttons = Vec::new();
        for (index, lang) in ALL.into_iter().enumerate() {
            let i = I18n::new(lang);
            let statics = [
                i.conflict_auto_resolve_button(),
                i.conflict_auto_resolve_hint(),
                i.conflict_open_conflicts_folder(),
                i.conflict_undo_last(),
                i.setting_conflict_criterion_label(),
                i.setting_conflict_criterion_modified(),
                i.setting_conflict_criterion_created(),
                i.setting_conflict_criterion_help(),
            ];
            for text in statics {
                assert!(!text.trim().is_empty(), "{lang:?}");
            }
            assert!(
                i.conflict_auto_resolve_hint().contains(".conflicts"),
                "{lang:?}"
            );
            let scope = [
                "남은 항목",
                "remaining",
                "残っている",
                "剩余",
                "quedan",
                "verbleibenden",
            ][index];
            let rows = [
                "행별",
                "each row",
                "行ごと",
                "各行",
                "cada fila",
                "jeder Zeile",
            ][index];
            let hint = i.conflict_auto_resolve_hint();
            assert!(
                hint.contains(scope) && hint.contains(rows),
                "{lang:?} {hint}"
            );
            assert!(
                i.conflict_open_conflicts_folder().contains(".conflicts"),
                "{lang:?}"
            );
            assert!(
                i.conflict_open_all_conflicts_folders()
                    .contains(".conflicts"),
                "{lang:?}"
            );
            assert!(!i.conflict_park_failed().trim().is_empty(), "{lang:?}");
            assert!(i.conflict_park_failed().contains(".conflicts"), "{lang:?}");
            assert!(i.conflict_park_folders(2).contains('2'), "{lang:?}");
            for (text, needle) in [
                (i.conflict_auto_moved_notice(3), ".conflicts"),
                (i.conflict_auto_skipped_same(3), "3"),
                (i.conflict_auto_kept_both(3), "3"),
                (i.conflict_auto_created_fallback(3), "3"),
                (i.conflict_undo_done(3), "3"),
            ] {
                assert!(!text.trim().is_empty(), "{lang:?}: {text}");
                assert!(text.contains('3'), "{lang:?}: {text}");
                assert!(text.contains(needle), "{lang:?}: {text}");
            }
            buttons.push(i.conflict_auto_resolve_button());
        }
        let ko = I18n::new(Language::Korean);
        assert_eq!(ko.conflict_auto_resolve_button(), "알아서 하기");
        assert_eq!(ko.conflict_undo_last(), "이전 충돌 정리 취소");
        assert_eq!(
            ko.setting_conflict_criterion_modified(),
            "수정 날짜가 최신인 쪽"
        );
        assert_eq!(
            ko.setting_conflict_criterion_created(),
            "만든 날짜가 최신인 쪽"
        );
        assert!(ko.setting_conflict_criterion_help().contains("복사"));
        assert!(ko.setting_conflict_criterion_help().contains("파일 시스템"));
        assert_eq!(
            ko.conflict_auto_moved_notice(4),
            "4개를 .conflicts로 옮겼어요"
        );
        assert_eq!(
            ko.conflict_park_failed(),
            "기존 파일을 .conflicts에 보관하지 못해 바꾸지 않았습니다"
        );
        assert_eq!(ko.conflict_park_folders(2), "보관 폴더 2곳");
        assert_eq!(
            ko.conflict_open_all_conflicts_folders(),
            "모든 .conflicts 폴더 열기"
        );
        let report = crate::fs_engine::CopyReport::from(crate::conflict_auto::PARK_FAILED);
        assert_eq!(ko.copy_error(&report), ko.conflict_park_failed());
        for (i, a) in buttons.iter().enumerate() {
            for b in &buttons[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn spanish_copy_and_move_of_one_item_are_singular() {
        let es = I18n::new(Language::Spanish);
        assert_eq!(es.status_copied_to(1, "Docs"), "Se copió 1 elemento a Docs");
        assert_eq!(es.status_moved_to(1, "Docs"), "Se movió 1 elemento a Docs");
        assert_eq!(
            es.status_copied_to(2, "Docs"),
            "Se copiaron 2 elementos a Docs"
        );
        assert_eq!(
            es.status_moved_to(2, "Docs"),
            "Se movieron 2 elementos a Docs"
        );
    }
}
