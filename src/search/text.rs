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
    pub fn cs_embed_waiting(&self) -> &'static str {
        self.pick([
            "의미 색인이 질문 읽기를 기다리는 중",
            "Meaning index waiting for the question reader",
            "意味の索引が質問の解析を待っています",
            "语义索引正在等待问题解析",
            "El índice semántico espera al lector de preguntas",
            "Bedeutungsindex wartet auf den Frageleser",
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
            "조건에 맞는 파일이 없습니다",
            "No files match these conditions",
            "条件に合うファイルはありません",
            "没有符合条件的文件",
            "Ningún archivo coincide con estas condiciones",
            "Keine Datei entspricht diesen Bedingungen",
        ])
    }
    /// How many files in this folder were looked through for an empty result.
    pub fn cs_looked_through(&self, n: usize) -> String {
        match self.lang {
            crate::config::Language::Korean => format!("이 폴더 {n}개를 찾아봤습니다"),
            crate::config::Language::English => {
                format!("Looked through {n} files in this folder")
            }
            crate::config::Language::Japanese => {
                format!("このフォルダーの {n} 件を調べました")
            }
            crate::config::Language::ChineseSimplified => {
                format!("已查看此文件夹中的 {n} 个文件")
            }
            crate::config::Language::Spanish => {
                format!("Se revisaron {n} archivos de esta carpeta")
            }
            crate::config::Language::German => {
                format!("{n} Dateien in diesem Ordner wurden angesehen")
            }
        }
    }
    pub fn cs_no_results_detail(&self) -> &'static str {
        self.pick([
            "조건에 맞는 파일이 없습니다. 조건을 빼거나 검색어를 바꿔 보세요.",
            "Nothing matched. Remove a condition, or change the words.",
            "条件に合うファイルはありません。条件を外すか、言葉を変えてください。",
            "没有符合条件的文件。去掉条件或改一下搜索词。",
            "Ningún archivo coincide. Quita una condición o cambia las palabras.",
            "Nichts passt. Eine Bedingung entfernen oder die Wörter ändern.",
        ])
    }
    pub fn cs_drop_kind(&self) -> &'static str {
        self.pick([
            "종류 조건 빼기",
            "Remove the kind",
            "種類の条件を外す",
            "去掉类型条件",
            "Quitar el tipo",
            "Art entfernen",
        ])
    }
    pub fn cs_drop_date(&self) -> &'static str {
        self.pick([
            "날짜 조건 빼기",
            "Remove the date",
            "日付の条件を外す",
            "去掉日期条件",
            "Quitar la fecha",
            "Datum entfernen",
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
    /// Shown after the folder changes, while a question is still unsearched.
    pub fn cs_search_again_prompt(&self) -> &'static str {
        self.pick([
            "폴더가 바뀌었습니다. 같은 검색을 이 폴더에서 다시 할까요?",
            "The folder changed. Run the same search in this folder?",
            "フォルダーが変わりました。同じ検索をこのフォルダーでやり直しますか？",
            "文件夹已更改。要在此文件夹中重新进行相同的搜索吗？",
            "La carpeta cambió. ¿Repetir la misma búsqueda en esta carpeta?",
            "Der Ordner hat sich geändert. Dieselbe Suche in diesem Ordner erneut ausführen?",
        ])
    }
    pub fn cs_search_again_yes(&self) -> &'static str {
        self.pick([
            "다시 찾기",
            "Search again",
            "再検索",
            "重新搜索",
            "Buscar de nuevo",
            "Erneut suchen",
        ])
    }
    pub fn cs_search_again_no(&self) -> &'static str {
        self.pick(["아니요", "No", "いいえ", "不", "No", "Nein"])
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
            "질문 해석 모델 (선택)",
            "Question reader (optional)",
            "質問解析モデル (任意)",
            "问题解析模型 (可选)",
            "Lector de preguntas (opcional)",
            "Frageleser (optional)",
        ])
    }
    pub fn cs_read_questions_note(&self) -> &'static str {
        self.pick([
            "규칙이 먼저 읽고 바로 찾습니다. 규칙이 풀지 못한 날짜·종류·정렬·제외만 모델에 묻고, 날짜 계산은 앱이 합니다. 모델이 채운 조건은 검색창 아래에 AI 표시로 나오며 지우거나 고칠 수 있습니다. 받기 전이나 '없음'이면 규칙만 씁니다.",
            "The rules read the question and search at once. Only dates, kinds, order and exclusions they could not read go to the model; the app does the date math. Conditions the model filled show under the search box marked AI, and can be removed or changed. Before the download, or with None: rules only.",
            "まずルールで読み取ってすぐ検索します。ルールで読めなかった日付・種類・並び順・除外だけをモデルに尋ね、日付の計算はアプリが行います。モデルが埋めた条件は検索欄の下に AI 印付きで表示され、削除や変更ができます。ダウンロード前や「なし」のときはルールだけを使います。",
            "先用规则理解问题并立即搜索。只有规则无法识别的日期、类型、排序和排除条件才交给模型,日期由应用计算。模型填写的条件会以 AI 标记显示在搜索框下方,可以删除或修改。下载前或选择「无」时只用规则。",
            "Las reglas leen la pregunta y buscan al instante. Solo las fechas, tipos, orden y exclusiones que no entienden van al modelo; la app calcula las fechas. Las condiciones que rellena el modelo aparecen bajo el cuadro de búsqueda marcadas con AI y se pueden quitar o cambiar. Antes de descargarlo, o con Ninguno: solo reglas.",
            "Die Regeln lesen die Frage und suchen sofort. Nur Datum, Art, Sortierung und Ausschlüsse, die sie nicht verstehen, gehen an das Modell; das Datum rechnet die App. Vom Modell gefüllte Bedingungen stehen mit AI markiert unter dem Suchfeld und lassen sich entfernen oder ändern. Vor dem Download oder bei „Keines“: nur Regeln.",
        ])
    }
    pub fn cs_reader_gemma_note(&self) -> &'static str {
        self.pick([
            "Gemma 4 E4B는 생각 모드를 끄고 씁니다. Qwen3-4B보다 크고(약 5 GB, 메모리 약 8 GiB) 두 배쯤 느립니다.",
            "Gemma 4 E4B runs with thinking off. It is larger than Qwen3-4B (about 5 GB, about 8 GiB of memory) and about twice as slow.",
            "Gemma 4 E4B は思考モードをオフにして使います。Qwen3-4B より大きく (約 5 GB、メモリ約 8 GiB)、2 倍ほど遅くなります。",
            "Gemma 4 E4B 在关闭思考模式下使用。它比 Qwen3-4B 大(约 5 GB,内存约 8 GiB),速度约慢一倍。",
            "Gemma 4 E4B se usa con el modo de pensamiento desactivado. Es más grande que Qwen3-4B (unos 5 GB, unos 8 GiB de memoria) y casi el doble de lento.",
            "Gemma 4 E4B läuft ohne Denkmodus. Es ist größer als Qwen3-4B (etwa 5 GB, etwa 8 GiB Speicher) und etwa halb so schnell.",
        ])
    }
    pub fn cs_reading_question(&self) -> &'static str {
        self.pick([
            "질문을 더 읽는 중…",
            "Reading the question further…",
            "質問をさらに解析中…",
            "正在进一步解析问题…",
            "Leyendo mejor la pregunta…",
            "Frage wird genauer gelesen …",
        ])
    }
    pub fn cs_chip_by_model(&self) -> &'static str {
        self.pick([
            "질문 해석 모델이 채운 조건입니다. 눌러서 고치거나 ×로 뺄 수 있습니다.",
            "Filled by the question reader. Click to change, or × to remove.",
            "質問解析モデルが埋めた条件です。クリックで変更、× で削除できます。",
            "此条件由问题解析模型填写。点击可修改,点 × 可移除。",
            "Condición rellenada por el lector de preguntas. Haz clic para cambiarla o × para quitarla.",
            "Vom Frageleser gefüllt. Zum Ändern klicken, mit × entfernen.",
        ])
    }
    pub fn cs_chip_edit(&self) -> &'static str {
        self.pick([
            "눌러서 고치기",
            "Click to change",
            "クリックで変更",
            "点击修改",
            "Haz clic para cambiar",
            "Zum Ändern klicken",
        ])
    }
    pub fn cs_chip_remove(&self) -> &'static str {
        self.pick([
            "이 조건 빼기",
            "Remove this condition",
            "この条件を外す",
            "移除此条件",
            "Quitar esta condición",
            "Diese Bedingung entfernen",
        ])
    }
    pub fn cs_add_condition(&self) -> &'static str {
        self.pick([
            "+ 조건",
            "+ Condition",
            "+ 条件",
            "+ 条件",
            "+ Condición",
            "+ Bedingung",
        ])
    }
    pub fn cs_cond_date(&self) -> &'static str {
        self.pick(["날짜", "Date", "日付", "日期", "Fecha", "Datum"])
    }
    pub fn cs_cond_size(&self) -> &'static str {
        self.pick(["크기", "Size", "サイズ", "大小", "Tamaño", "Größe"])
    }
    pub fn cs_cond_kind(&self) -> &'static str {
        self.pick(["종류", "Kind", "種類", "类型", "Tipo", "Art"])
    }
    pub fn cs_cond_sort(&self) -> &'static str {
        self.pick(["정렬", "Order", "並び順", "排序", "Orden", "Sortierung"])
    }
    pub fn cs_cond_exclude(&self) -> &'static str {
        self.pick([
            "제외",
            "Leave out",
            "除外",
            "排除",
            "Excluir",
            "Ausschließen",
        ])
    }
    pub fn cs_exclude_add(&self) -> &'static str {
        self.pick([
            "빼기",
            "Leave out",
            "除外する",
            "排除",
            "Excluir",
            "Ausschließen",
        ])
    }
    pub fn cs_sort_newest(&self) -> &'static str {
        self.pick([
            "최근 순",
            "Newest first",
            "新しい順",
            "最新优先",
            "Más recientes primero",
            "Neueste zuerst",
        ])
    }
    pub fn cs_sort_oldest(&self) -> &'static str {
        self.pick([
            "오래된 순",
            "Oldest first",
            "古い順",
            "最早优先",
            "Más antiguos primero",
            "Älteste zuerst",
        ])
    }
    pub fn cs_sort_largest(&self) -> &'static str {
        self.pick([
            "큰 순",
            "Largest first",
            "大きい順",
            "最大优先",
            "Más grandes primero",
            "Größte zuerst",
        ])
    }
    pub fn cs_date_today(&self) -> &'static str {
        self.pick(["오늘", "Today", "今日", "今天", "Hoy", "Heute"])
    }
    pub fn cs_date_last7(&self) -> &'static str {
        self.pick([
            "최근 7일",
            "Last 7 days",
            "過去7日",
            "最近 7 天",
            "Últimos 7 días",
            "Letzte 7 Tage",
        ])
    }
    pub fn cs_date_this_month(&self) -> &'static str {
        self.pick([
            "이번 달",
            "This month",
            "今月",
            "本月",
            "Este mes",
            "Dieser Monat",
        ])
    }
    pub fn cs_date_last_month(&self) -> &'static str {
        self.pick([
            "지난달",
            "Last month",
            "先月",
            "上个月",
            "El mes pasado",
            "Letzter Monat",
        ])
    }
    pub fn cs_date_this_year(&self) -> &'static str {
        self.pick([
            "올해",
            "This year",
            "今年",
            "今年",
            "Este año",
            "Dieses Jahr",
        ])
    }
    pub fn cs_date_last_year(&self) -> &'static str {
        self.pick([
            "작년",
            "Last year",
            "昨年",
            "去年",
            "El año pasado",
            "Letztes Jahr",
        ])
    }
    pub fn cs_reader_none(&self) -> &'static str {
        self.pick([
            "없음 (규칙만)",
            "None (rules only)",
            "なし (ルールのみ)",
            "无 (仅规则)",
            "Ninguno (solo reglas)",
            "Keines (nur Regeln)",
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
    pub fn cs_scope_label(&self) -> &'static str {
        self.pick(["범위", "Scope", "範囲", "范围", "Ámbito", "Bereich"])
    }
    pub fn cs_scope_folder(&self) -> &'static str {
        self.pick([
            "이 폴더",
            "This folder",
            "このフォルダー",
            "此文件夹",
            "Esta carpeta",
            "Dieser Ordner",
        ])
    }
    pub fn cs_scope_indexed(&self) -> &'static str {
        self.pick([
            "색인한 모든 폴더",
            "All indexed folders",
            "索引したすべてのフォルダー",
            "所有已索引的文件夹",
            "Todas las carpetas indexadas",
            "Alle indexierten Ordner",
        ])
    }
    pub fn cs_search_indexed(&self) -> &'static str {
        self.pick([
            "색인한 모든 폴더에서 찾기",
            "Search all indexed folders",
            "索引したすべてのフォルダーから探す",
            "在所有已索引的文件夹中查找",
            "Buscar en todas las carpetas indexadas",
            "In allen indexierten Ordnern suchen",
        ])
    }
    pub fn cs_cancel(&self) -> &'static str {
        self.pick([
            "취소",
            "Cancel",
            "キャンセル",
            "取消",
            "Cancelar",
            "Abbrechen",
        ])
    }
    pub fn cs_search_cancelled(&self) -> &'static str {
        self.pick([
            "검색을 멈췄습니다",
            "Search stopped",
            "検索を止めました",
            "已停止搜索",
            "La búsqueda se detuvo",
            "Die Suche wurde angehalten",
        ])
    }
    /// How many indexed folders were searched for an empty global result.
    pub fn cs_indexed_looked(&self, n: usize) -> String {
        match self.lang {
            crate::config::Language::Korean => format!("색인 {n}개를 찾아봤습니다"),
            crate::config::Language::English => format!("Looked through {n} indexes"),
            crate::config::Language::Japanese => format!("索引 {n} 件を調べました"),
            crate::config::Language::ChineseSimplified => format!("已查看 {n} 个索引"),
            crate::config::Language::Spanish => format!("Se revisaron {n} índices"),
            crate::config::Language::German => format!("{n} Indexe wurden angesehen"),
        }
    }
    /// Indexes searched so far, out of the ones that will be searched.
    pub fn cs_index_progress(&self, done: usize, total: usize) -> String {
        match self.lang {
            crate::config::Language::Korean => format!("색인 {done}/{total}"),
            crate::config::Language::English => format!("Indexes {done}/{total}"),
            crate::config::Language::Japanese => format!("索引 {done}/{total}"),
            crate::config::Language::ChineseSimplified => format!("索引 {done}/{total}"),
            crate::config::Language::Spanish => format!("Índices {done}/{total}"),
            crate::config::Language::German => format!("Indexe {done}/{total}"),
        }
    }
    /// The indexed folder a result was read from.
    pub fn cs_hit_source(&self, folder: &str) -> String {
        match self.lang {
            crate::config::Language::Korean => format!("출처: {folder}"),
            crate::config::Language::English => format!("From: {folder}"),
            crate::config::Language::Japanese => format!("出典: {folder}"),
            crate::config::Language::ChineseSimplified => format!("来源: {folder}"),
            crate::config::Language::Spanish => format!("Origen: {folder}"),
            crate::config::Language::German => format!("Quelle: {folder}"),
        }
    }
    /// Indexes whose folder path was never recorded.
    pub fn cs_unknown_indexes(&self, n: usize) -> String {
        match self.lang {
            crate::config::Language::Korean => {
                format!("경로를 모르는 색인 {n}개는 그 폴더를 한 번 열면 포함됩니다")
            }
            crate::config::Language::English => format!(
                "{n} indexes have no folder path yet. Open that folder once to include them"
            ),
            crate::config::Language::Japanese => format!(
                "フォルダーが分からない索引が {n} 件あります。そのフォルダーを一度開くと含まれます"
            ),
            crate::config::Language::ChineseSimplified => {
                format!("有 {n} 个索引还不知道文件夹路径。打开一次该文件夹后就会包含")
            }
            crate::config::Language::Spanish => format!(
                "{n} índices no tienen ruta de carpeta. Ábrela una vez para incluirlos"
            ),
            crate::config::Language::German => format!(
                "{n} Indexe haben noch keinen Ordnerpfad. Den Ordner einmal öffnen, dann sind sie dabei"
            ),
        }
    }
    /// Indexes that were there but could not be opened or searched.
    pub fn cs_unread_indexes(&self, n: usize) -> String {
        match self.lang {
            crate::config::Language::Korean => format!("읽지 못한 색인 {n}개"),
            crate::config::Language::English => format!("{n} indexes could not be read"),
            crate::config::Language::Japanese => format!("読めなかった索引が {n} 件あります"),
            crate::config::Language::ChineseSimplified => format!("有 {n} 个索引未能读取"),
            crate::config::Language::Spanish => format!("No se pudieron leer {n} índices"),
            crate::config::Language::German => format!("{n} Indexe konnten nicht gelesen werden"),
        }
    }
    /// The global search thread stopped on a panic.
    pub fn cs_search_panicked(&self) -> &'static str {
        self.pick([
            "검색 중 오류가 나서 멈췄습니다",
            "The search stopped after an error",
            "検索中のエラーで止まりました",
            "搜索因错误而停止",
            "La búsqueda se detuvo por un error",
            "Die Suche ist wegen eines Fehlers stehen geblieben",
        ])
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Language;
    use crate::i18n::I18n;

    #[test]
    fn every_search_text_exists_in_every_language() {
        let all: [fn(&I18n) -> &'static str; 47] = [
            I18n::cs_toggle,
            I18n::cs_toggle_tip,
            I18n::cs_field_hint,
            I18n::cs_opening,
            I18n::cs_reading,
            I18n::cs_embedding,
            I18n::cs_embed_waiting,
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
        let more: [fn(&I18n) -> &'static str; 38] = [
            I18n::cs_reader_none,
            I18n::cs_reading_question,
            I18n::cs_chip_by_model,
            I18n::cs_chip_edit,
            I18n::cs_chip_remove,
            I18n::cs_add_condition,
            I18n::cs_cond_date,
            I18n::cs_cond_size,
            I18n::cs_cond_kind,
            I18n::cs_cond_sort,
            I18n::cs_cond_exclude,
            I18n::cs_exclude_add,
            I18n::cs_sort_newest,
            I18n::cs_sort_oldest,
            I18n::cs_sort_largest,
            I18n::cs_date_today,
            I18n::cs_date_last7,
            I18n::cs_date_this_month,
            I18n::cs_date_last_month,
            I18n::cs_date_this_year,
            I18n::cs_date_last_year,
            I18n::cs_working,
            I18n::cs_read_questions,
            I18n::cs_read_questions_note,
            I18n::cs_reader_gemma_note,
            I18n::cs_index_place,
            I18n::cs_limits,
            I18n::cs_use_this_folder,
            I18n::cs_search_again_prompt,
            I18n::cs_search_again_yes,
            I18n::cs_search_again_no,
            I18n::cs_scope_label,
            I18n::cs_scope_folder,
            I18n::cs_scope_indexed,
            I18n::cs_search_indexed,
            I18n::cs_cancel,
            I18n::cs_search_cancelled,
            I18n::cs_search_panicked,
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

    #[test]
    fn the_empty_result_says_how_many_were_looked_through() {
        let ko = I18n::new(Language::Korean);
        assert_eq!(ko.cs_no_results(), "조건에 맞는 파일이 없습니다");
        assert_eq!(ko.cs_looked_through(3204), "이 폴더 3204개를 찾아봤습니다");
        let en = I18n::new(Language::English);
        assert!(en.cs_looked_through(3).contains('3'));
        assert_ne!(ko.cs_looked_through(3), en.cs_looked_through(3));
        assert_eq!(ko.cs_unread_indexes(2), "읽지 못한 색인 2개");
        assert_ne!(ko.cs_unread_indexes(2), en.cs_unread_indexes(2));
        assert_ne!(ko.cs_search_panicked(), en.cs_search_panicked());
    }
}
