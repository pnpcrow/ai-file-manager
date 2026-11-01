//! The words of content and meaning search, in every language of the app.

use crate::i18n::I18n;

impl I18n {
    pub fn cs_toggle(&self) -> &'static str {
        self.pick([
            "내용·의미",
            "Contents",
            "内容・意味",
            "内容·语义",
            "Contenido",
            "Inhalt",
        ])
    }
    pub fn cs_toggle_tip(&self) -> &'static str {
        self.pick([
            "파일 내용과 의미로 이 폴더(하위 폴더 포함)를 찾습니다. 색인은 이 PC에만 둡니다.",
            "Search this folder and its subfolders by file contents and meaning. The index stays on this PC.",
            "ファイルの内容と意味でこのフォルダー(サブフォルダーを含む)を検索します。索引はこのPCにだけ保存します。",
            "按文件内容和语义搜索此文件夹(含子文件夹)。索引只保存在这台电脑上。",
            "Busca en esta carpeta y sus subcarpetas por contenido y significado. El índice se queda en este equipo.",
            "Durchsucht diesen Ordner samt Unterordnern nach Inhalt und Bedeutung. Der Index bleibt auf diesem PC.",
        ])
    }
    pub fn cs_field_hint(&self) -> &'static str {
        self.pick([
            "내용으로 찾기 (Enter)",
            "Search contents (Enter)",
            "内容で検索 (Enter)",
            "按内容搜索 (Enter)",
            "Buscar en el contenido (Intro)",
            "Inhalt durchsuchen (Enter)",
        ])
    }
    pub fn cs_opening(&self) -> &'static str {
        self.pick([
            "색인을 여는 중…",
            "Opening the index…",
            "索引を開いています…",
            "正在打开索引…",
            "Abriendo el índice…",
            "Index wird geöffnet …",
        ])
    }
    pub fn cs_reading(&self) -> &'static str {
        self.pick([
            "파일 읽는 중",
            "Reading files",
            "ファイルを読み込み中",
            "正在读取文件",
            "Leyendo archivos",
            "Dateien werden gelesen",
        ])
    }
    pub fn cs_embedding(&self) -> &'static str {
        self.pick([
            "의미 색인 만드는 중",
            "Building the meaning index",
            "意味の索引を作成中",
            "正在建立语义索引",
            "Creando el índice semántico",
            "Bedeutungsindex wird erstellt",
        ])
    }
    pub fn cs_files(&self) -> &'static str {
        self.pick([
            "색인한 파일",
            "Files indexed",
            "索引済みファイル",
            "已索引文件",
            "Archivos indexados",
            "Indizierte Dateien",
        ])
    }
    pub fn cs_failed(&self) -> &'static str {
        self.pick([
            "색인을 열지 못했습니다",
            "The index could not be opened",
            "索引を開けませんでした",
            "无法打开索引",
            "No se pudo abrir el índice",
            "Der Index konnte nicht geöffnet werden",
        ])
    }
    pub fn cs_truncated(&self) -> &'static str {
        self.pick([
            "파일이 너무 많아 50,000개까지만 색인합니다",
            "Too many files: only the first 50,000 are indexed",
            "ファイルが多すぎるため、50,000件までしか索引しません",
            "文件太多:只索引前 50,000 个",
            "Demasiados archivos: solo se indexan los primeros 50.000",
            "Zu viele Dateien: nur die ersten 50.000 werden indiziert",
        ])
    }
    pub fn cs_vectors_full(&self) -> &'static str {
        self.pick([
            "의미 색인이 한도(20,000개)에 이르러 나머지 파일은 단어로만 찾습니다",
            "The meaning index is full (20,000); other files are found by words only",
            "意味の索引が上限(20,000件)に達したため、残りのファイルは単語だけで検索します",
            "语义索引已满(20,000 个),其余文件只按词语搜索",
            "El índice semántico está lleno (20.000); los demás archivos solo se buscan por palabras",
            "Der Bedeutungsindex ist voll (20.000); weitere Dateien werden nur über Wörter gefunden",
        ])
    }
    pub fn cs_watch_failed(&self) -> &'static str {
        self.pick([
            "폴더 변경을 지켜보지 못합니다. 다음에 열 때 다시 비교합니다",
            "Changes in this folder are not watched; they are compared the next time it is opened",
            "フォルダーの変更を監視できません。次に開いたときに比較し直します",
            "无法监视此文件夹的变化;下次打开时会重新比较",
            "No se vigilan los cambios de esta carpeta; se comparan la próxima vez que se abra",
            "Änderungen in diesem Ordner werden nicht überwacht; beim nächsten Öffnen wird neu verglichen",
        ])
    }
    pub fn cs_no_model(&self) -> &'static str {
        self.pick([
            "의미 검색은 꺼져 있어 단어로만 찾습니다. AI 설정에서 검색 모델을 내려받으면 켜집니다.",
            "Meaning search is off, so only words are matched. Download a search model in the AI settings to turn it on.",
            "意味検索はオフのため、単語だけで検索します。AI 設定で検索モデルをダウンロードするとオンになります。",
            "语义搜索已关闭,只按词语匹配。在 AI 设置中下载搜索模型即可开启。",
            "La búsqueda semántica está desactivada y solo se buscan palabras. Descarga un modelo de búsqueda en los ajustes de IA para activarla.",
            "Die Bedeutungssuche ist aus, es werden nur Wörter gesucht. Laden Sie in den KI-Einstellungen ein Suchmodell herunter, um sie einzuschalten.",
        ])
    }
    pub fn cs_no_dictionary(&self) -> &'static str {
        self.pick([
            "AI 설정에서 한국어 사전을 받으면 낱말을 더 정확히 찾습니다.",
            "Download the Korean dictionary in the AI settings to match Korean words more precisely.",
            "AI 設定で韓国語辞書をダウンロードすると、韓国語の単語をより正確に検索できます。",
            "在 AI 设置中下载韩语词典,可以更准确地匹配韩语词语。",
            "Descarga el diccionario coreano en los ajustes de IA para buscar palabras coreanas con más precisión.",
            "Laden Sie in den KI-Einstellungen das koreanische Wörterbuch herunter, um koreanische Wörter genauer zu finden.",
        ])
    }
    pub fn cs_open_settings(&self) -> &'static str {
        self.pick([
            "AI 설정 열기",
            "Open AI settings",
            "AI 設定を開く",
            "打开 AI 设置",
            "Abrir ajustes de IA",
            "KI-Einstellungen öffnen",
        ])
    }
    pub fn cs_model_failed(&self) -> &'static str {
        self.pick([
            "검색 모델이 답하지 않아 단어로만 찾았습니다",
            "The search model did not answer, so only words were matched",
            "検索モデルが応答しなかったため、単語だけで検索しました",
            "搜索模型没有响应,只按词语进行了匹配",
            "El modelo de búsqueda no respondió; solo se buscaron palabras",
            "Das Suchmodell hat nicht geantwortet, daher wurden nur Wörter gesucht",
        ])
    }
    pub fn cs_model_read(&self) -> &'static str {
        self.pick([
            "질문 해석 모델이 조건을 더했습니다",
            "The question reader added conditions",
            "質問解析モデルが条件を追加しました",
            "问题解析模型补充了条件",
            "El lector de preguntas añadió condiciones",
            "Der Frageleser hat Bedingungen ergänzt",
        ])
    }
    pub fn cs_searching(&self) -> &'static str {
        self.pick([
            "찾는 중…",
            "Searching…",
            "検索中…",
            "正在搜索…",
            "Buscando…",
            "Suche läuft …",
        ])
    }
    pub fn cs_no_results(&self) -> &'static str {
        self.pick([
            "찾은 파일이 없습니다",
            "No files found",
            "見つかったファイルはありません",
            "没有找到文件",
            "No se encontraron archivos",
            "Keine Dateien gefunden",
        ])
    }
    pub fn cs_results(&self) -> &'static str {
        self.pick([
            "결과",
            "Results",
            "結果",
            "结果",
            "Resultados",
            "Ergebnisse",
        ])
    }
    pub fn cs_by_words(&self) -> &'static str {
        self.pick(["단어", "Words", "単語", "词语", "Palabras", "Wörter"])
    }
    pub fn cs_by_meaning(&self) -> &'static str {
        self.pick([
            "의미",
            "Meaning",
            "意味",
            "语义",
            "Significado",
            "Bedeutung",
        ])
    }
    pub fn cs_reveal_tip(&self) -> &'static str {
        self.pick([
            "클릭: 이 파일이 있는 폴더로 가서 선택",
            "Click: go to its folder and select it",
            "クリック: このファイルのフォルダーに移動して選択",
            "单击:转到所在文件夹并选中",
            "Clic: ir a su carpeta y seleccionarlo",
            "Klick: zum Ordner wechseln und Datei auswählen",
        ])
    }
    pub fn cs_use_this_folder(&self) -> &'static str {
        self.pick([
            "이 폴더에서 찾기",
            "Search this folder",
            "このフォルダーで検索",
            "在此文件夹中搜索",
            "Buscar en esta carpeta",
            "Diesen Ordner durchsuchen",
        ])
    }
    pub fn cs_close(&self) -> &'static str {
        self.pick(["닫기", "Close", "閉じる", "关闭", "Cerrar", "Schließen"])
    }

    // AI settings
    pub fn cs_route_external_why(&self) -> &'static str {
        self.pick([
            "검색은 내 PC에서만 실행됩니다",
            "Search runs on this PC only",
            "検索はこのPCでのみ実行されます",
            "搜索只在这台电脑上运行",
            "La búsqueda solo se ejecuta en este equipo",
            "Die Suche läuft nur auf diesem PC",
        ])
    }
    pub fn cs_local_note(&self) -> &'static str {
        self.pick([
            "모델이 없거나 준비 중이면 단어로만 찾습니다",
            "Words only while the model is missing or getting ready",
            "モデルがないか準備中の間は、単語だけで検索します",
            "模型缺失或准备中时只按词语搜索",
            "Solo palabras mientras falta el modelo o se está preparando",
            "Nur Wörter, solange das Modell fehlt oder vorbereitet wird",
        ])
    }
    pub fn cs_model(&self) -> &'static str {
        self.pick([
            "검색 모델",
            "Search model",
            "検索モデル",
            "搜索模型",
            "Modelo de búsqueda",
            "Suchmodell",
        ])
    }
    pub fn cs_model_none(&self) -> &'static str {
        self.pick([
            "고르지 않음",
            "None",
            "選択しない",
            "不选择",
            "Ninguno",
            "Keines",
        ])
    }
    pub fn cs_recommended(&self) -> &'static str {
        self.pick([
            "권장",
            "Recommended",
            "推奨",
            "推荐",
            "Recomendado",
            "Empfohlen",
        ])
    }
    pub fn cs_installed(&self) -> &'static str {
        self.pick([
            "설치됨",
            "Installed",
            "インストール済み",
            "已安装",
            "Instalado",
            "Installiert",
        ])
    }
    pub fn cs_not_installed(&self) -> &'static str {
        self.pick([
            "설치 안 됨",
            "Not installed",
            "未インストール",
            "未安装",
            "No instalado",
            "Nicht installiert",
        ])
    }
    pub fn cs_download(&self) -> &'static str {
        self.pick([
            "내려받기…",
            "Download…",
            "ダウンロード…",
            "下载…",
            "Descargar…",
            "Herunterladen …",
        ])
    }
    pub fn cs_remove(&self) -> &'static str {
        self.pick(["삭제", "Remove", "削除", "删除", "Eliminar", "Entfernen"])
    }
    pub fn cs_lfm_note(&self) -> &'static str {
        self.pick([
            "LFM 모델은 연 매출 1,000만 달러(USD 10M) 이상인 회사의 상업적 사용이 허용되지 않습니다 (LFM Open License).",
            "LFM models may not be used commercially by companies with USD 10M or more in annual revenue (LFM Open License).",
            "LFM モデルは、年間売上 1,000 万米ドル以上の企業による商用利用が認められていません (LFM Open License)。",
            "年收入达到或超过 1000 万美元的公司不得将 LFM 模型用于商业用途(LFM Open License)。",
            "Los modelos LFM no pueden usarse comercialmente en empresas con ingresos anuales de 10 M USD o más (LFM Open License).",
            "LFM-Modelle dürfen von Unternehmen mit mindestens 10 Mio. USD Jahresumsatz nicht kommerziell genutzt werden (LFM Open License).",
        ])
    }
    pub fn cs_rebuild_note(&self) -> &'static str {
        self.pick([
            "모델이나 설정을 바꾸면 의미 색인을 처음부터 다시 만듭니다. 모델은 앱에 들어 있지 않으며 내려받기 전에는 의미 검색이 꺼져 있습니다.",
            "Changing the model or its settings rebuilds the meaning index. Models are not bundled; meaning search stays off until one is downloaded.",
            "モデルや設定を変えると、意味の索引を最初から作り直します。モデルはアプリに含まれず、ダウンロードするまで意味検索はオフです。",
            "更换模型或其设置会重新建立语义索引。应用不附带模型,下载前语义搜索保持关闭。",
            "Cambiar el modelo o sus ajustes reconstruye el índice semántico. Los modelos no vienen incluidos; la búsqueda semántica sigue desactivada hasta descargar uno.",
            "Ein anderes Modell oder geänderte Einstellungen bauen den Bedeutungsindex neu auf. Modelle sind nicht enthalten; bis zum Download bleibt die Bedeutungssuche aus.",
        ])
    }
    pub fn cs_own_model(&self) -> &'static str {
        self.pick([
            "직접 추가한 GGUF 모델",
            "Your own GGUF model",
            "独自の GGUF モデル",
            "自己的 GGUF 模型",
            "Tu propio modelo GGUF",
            "Eigenes GGUF-Modell",
        ])
    }
    pub fn cs_own_model_note(&self) -> &'static str {
        self.pick([
            "임베딩을 내는 GGUF라면 쓸 수 있습니다. 로컬 AI 실행기(다른 로컬 모델을 하나 설치하면 함께 설치됨)가 있어야 합니다.",
            "Any GGUF that outputs embeddings works. It needs the local AI runtime, which comes with any installed local model.",
            "埋め込みを出力する GGUF なら使えます。ローカル AI ランタイム(ほかのローカルモデルを入れると一緒に入ります)が必要です。",
            "任何输出嵌入向量的 GGUF 都可以使用。需要本地 AI 运行环境(安装任一本地模型时会一并安装)。",
            "Sirve cualquier GGUF que genere embeddings. Necesita el entorno de IA local, que se instala con cualquier modelo local.",
            "Jedes GGUF, das Embeddings ausgibt, funktioniert. Es braucht die lokale KI-Laufzeit, die mit jedem lokalen Modell installiert wird.",
        ])
    }
    pub fn cs_field_name(&self) -> &'static str {
        self.pick(["이름", "Name", "名前", "名称", "Nombre", "Name"])
    }
    pub fn cs_field_file(&self) -> &'static str {
        self.pick([
            "GGUF 파일",
            "GGUF file",
            "GGUF ファイル",
            "GGUF 文件",
            "Archivo GGUF",
            "GGUF-Datei",
        ])
    }
    pub fn cs_field_query_prefix(&self) -> &'static str {
        self.pick([
            "질문 앞 글",
            "Query prefix",
            "クエリ接頭辞",
            "查询前缀",
            "Prefijo de consulta",
            "Abfragepräfix",
        ])
    }
    pub fn cs_field_document_prefix(&self) -> &'static str {
        self.pick([
            "문서 앞 글",
            "Document prefix",
            "文書接頭辞",
            "文档前缀",
            "Prefijo de documento",
            "Dokumentpräfix",
        ])
    }
    pub fn cs_field_context(&self) -> &'static str {
        self.pick([
            "문맥 길이 (-c)",
            "Context (-c)",
            "コンテキスト長 (-c)",
            "上下文长度 (-c)",
            "Contexto (-c)",
            "Kontext (-c)",
        ])
    }
    pub fn cs_field_dim(&self) -> &'static str {
        self.pick([
            "차원",
            "Dimension",
            "次元",
            "维度",
            "Dimensión",
            "Dimension",
        ])
    }
    pub fn cs_field_pooling(&self) -> &'static str {
        self.pick([
            "풀링",
            "Pooling",
            "プーリング",
            "池化",
            "Pooling",
            "Pooling",
        ])
    }
    pub fn cs_add(&self) -> &'static str {
        self.pick(["추가", "Add", "追加", "添加", "Añadir", "Hinzufügen"])
    }
    pub fn cs_dictionary(&self) -> &'static str {
        self.pick([
            "한국어 사전 (mecab-ko-dic, Apache-2.0)",
            "Korean dictionary (mecab-ko-dic, Apache-2.0)",
            "韓国語辞書 (mecab-ko-dic、Apache-2.0)",
            "韩语词典 (mecab-ko-dic,Apache-2.0)",
            "Diccionario coreano (mecab-ko-dic, Apache-2.0)",
            "Koreanisches Wörterbuch (mecab-ko-dic, Apache-2.0)",
        ])
    }
    pub fn cs_dictionary_note(&self) -> &'static str {
        self.pick([
            "약 20 MB를 내려받아 86 MB로 풉니다. 없으면 두 글자 단위로만 찾습니다. 바꾸면 단어 색인을 다시 만듭니다.",
            "Downloads about 20 MB and unpacks to 86 MB. Without it, Korean is matched by two-letter pieces. Changing it rebuilds the word index.",
            "約 20 MB をダウンロードし、86 MB に展開します。ない場合は 2 文字単位でのみ検索します。変更すると単語の索引を作り直します。",
            "下载约 20 MB,解压后 86 MB。没有词典时只按两个字一组匹配。更改后会重建词语索引。",
            "Descarga unos 20 MB y ocupa 86 MB al descomprimir. Sin él, el coreano se busca por pares de letras. Cambiarlo reconstruye el índice de palabras.",
            "Lädt etwa 20 MB herunter und entpackt auf 86 MB. Ohne es wird Koreanisch nur über Zweizeichen-Stücke gesucht. Eine Änderung baut den Wortindex neu auf.",
        ])
    }
    pub fn cs_working(&self) -> &'static str {
        self.pick([
            "진행 중…",
            "Working…",
            "処理中…",
            "处理中…",
            "En curso…",
            "Läuft …",
        ])
    }
    pub fn cs_read_questions(&self) -> &'static str {
        self.pick([
            "질문 해석 모델 사용 (LFM2-350M-Extract, 실험 기능)",
            "Use the question reader (LFM2-350M-Extract, experimental)",
            "質問解析モデルを使う (LFM2-350M-Extract、試験機能)",
            "使用问题解析模型 (LFM2-350M-Extract,实验功能)",
            "Usar el lector de preguntas (LFM2-350M-Extract, experimental)",
            "Frageleser verwenden (LFM2-350M-Extract, experimentell)",
        ])
    }
    pub fn cs_read_questions_note(&self) -> &'static str {
        self.pick([
            "규칙이 풀지 못한 날짜·정렬·제외 조건만 모델에 묻고, 날짜 계산은 앱이 합니다. 맞지 않는 답은 버립니다. 없거나 끄면 규칙만 씁니다.",
            "Only date, order and exclusion hints the rules could not read are asked; the app does the date math and drops answers that do not fit. Missing or off: rules only.",
            "ルールで読めなかった日付・並び順・除外の条件だけをモデルに尋ね、日付の計算はアプリが行います。合わない答えは捨てます。ない場合やオフのときはルールだけを使います。",
            "只把规则无法识别的日期、排序和排除条件交给模型,日期由应用计算,不合理的回答会被丢弃。没有模型或关闭时只用规则。",
            "Solo se preguntan las pistas de fecha, orden y exclusión que las reglas no entienden; la app calcula las fechas y descarta respuestas que no encajan. Sin modelo o desactivado: solo reglas.",
            "Nur Datums-, Sortier- und Ausschlusshinweise, die die Regeln nicht verstehen, werden gefragt; das Datum rechnet die App, unpassende Antworten werden verworfen. Fehlt es oder ist es aus: nur Regeln.",
        ])
    }
    pub fn cs_index_place(&self) -> &'static str {
        self.pick([
            "색인 위치",
            "Index location",
            "索引の場所",
            "索引位置",
            "Ubicación del índice",
            "Speicherort des Index",
        ])
    }
    pub fn cs_limits(&self) -> &'static str {
        self.pick([
            "폴더마다 파일 50,000개, 파일당 200,000자, 본문 합계 512 MB까지 읽습니다.",
            "Per folder: up to 50,000 files, 200,000 characters per file and 512 MB of text in total.",
            "フォルダーごとに最大 50,000 ファイル、1 ファイル 200,000 文字、本文合計 512 MB まで読み込みます。",
            "每个文件夹最多读取 50,000 个文件,每个文件 200,000 个字符,正文合计 512 MB。",
            "Por carpeta: hasta 50.000 archivos, 200.000 caracteres por archivo y 512 MB de texto en total.",
            "Pro Ordner: bis zu 50.000 Dateien, 200.000 Zeichen pro Datei und insgesamt 512 MB Text.",
        ])
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Language;
    use crate::i18n::I18n;

    #[test]
    fn every_search_text_exists_in_every_language() {
        let all: [fn(&I18n) -> &'static str; 46] = [
            I18n::cs_toggle,
            I18n::cs_toggle_tip,
            I18n::cs_field_hint,
            I18n::cs_opening,
            I18n::cs_reading,
            I18n::cs_embedding,
            I18n::cs_files,
            I18n::cs_failed,
            I18n::cs_truncated,
            I18n::cs_vectors_full,
            I18n::cs_watch_failed,
            I18n::cs_no_model,
            I18n::cs_no_dictionary,
            I18n::cs_open_settings,
            I18n::cs_model_failed,
            I18n::cs_model_read,
            I18n::cs_searching,
            I18n::cs_no_results,
            I18n::cs_results,
            I18n::cs_by_words,
            I18n::cs_by_meaning,
            I18n::cs_reveal_tip,
            I18n::cs_close,
            I18n::cs_route_external_why,
            I18n::cs_local_note,
            I18n::cs_model,
            I18n::cs_model_none,
            I18n::cs_recommended,
            I18n::cs_installed,
            I18n::cs_not_installed,
            I18n::cs_download,
            I18n::cs_remove,
            I18n::cs_lfm_note,
            I18n::cs_rebuild_note,
            I18n::cs_own_model,
            I18n::cs_own_model_note,
            I18n::cs_field_name,
            I18n::cs_field_file,
            I18n::cs_field_query_prefix,
            I18n::cs_field_document_prefix,
            I18n::cs_field_context,
            I18n::cs_field_dim,
            I18n::cs_field_pooling,
            I18n::cs_add,
            I18n::cs_dictionary,
            I18n::cs_dictionary_note,
        ];
        let more: [fn(&I18n) -> &'static str; 6] = [
            I18n::cs_working,
            I18n::cs_read_questions,
            I18n::cs_read_questions_note,
            I18n::cs_index_place,
            I18n::cs_limits,
            I18n::cs_use_this_folder,
        ];
        let langs = [
            Language::Korean,
            Language::English,
            Language::Japanese,
            Language::ChineseSimplified,
            Language::Spanish,
            Language::German,
        ];
        for f in all.iter().chain(more.iter()) {
            let texts: Vec<_> = langs.iter().map(|l| f(&I18n::new(*l))).collect();
            assert!(texts.iter().all(|t| !t.trim().is_empty()), "{texts:?}");
            assert_ne!(texts[0], texts[1], "{texts:?}");
        }
    }
}
