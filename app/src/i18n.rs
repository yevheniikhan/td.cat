//! Interface strings (Ukrainian / English).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Uk,
    En,
}

impl Lang {
    pub fn from_code(c: &str) -> Lang {
        if c.starts_with("en") {
            Lang::En
        } else {
            Lang::Uk
        }
    }
    pub fn code(&self) -> &'static str {
        match self {
            Lang::Uk => "uk",
            Lang::En => "en",
        }
    }
}

const T: &[(&str, &str, &str)] = &[
    ("open", "Відкрити…", "Open…"),
    ("save", "Зберегти…", "Save…"),
    ("translate", "Перекласти", "Translate"),
    ("translate_sel", "Перекласти виділений", "Translate selected"),
    ("pretranslate", "З пам'яті", "From TM"),
    ("build", "Зібрати", "Build"),
    ("qa", "QA", "QA"),
    ("export", "Експорт:", "Export:"),
    ("import", "Імпорт…", "Import…"),
    ("settings", "Налаштування", "Settings"),
    ("glossaries", "Глосарії", "Glossaries"),
    ("history", "Журнал", "Log"),
    ("about", "Про програму", "About"),
    ("provider", "Сценарій", "Provider"),
    ("source", "Джерело", "Source"),
    ("target", "Переклад", "Target"),
    ("status", "Статус", "Status"),
    ("match", "Збіг", "Match"),
    ("origin", "Походження", "Origin"),
    ("parts", "Сторінки / частини", "Pages / parts"),
    ("blocks", "Блоки", "Blocks"),
    ("all", "Усі", "All"),
    ("inspector", "Інспектор", "Inspector"),
    ("tm", "TM", "TM"),
    ("terms", "Терміни", "Terms"),
    ("confirm", "Підтвердити (Ctrl+Enter)", "Confirm (Ctrl+Enter)"),
    ("copy_source", "Копіювати джерело", "Copy source"),
    ("reviewed", "Перевірено (Ctrl+R)", "Reviewed (Ctrl+R)"),
    ("approve", "Затвердити", "Approve"),
    ("reject", "Відхилити", "Reject"),
    ("prev", "‹ Попередній", "‹ Previous"),
    ("next", "Наступний ›", "Next ›"),
    ("drop_hint", "Перетягніть сюди PDF, DOCX або PPTX чи натисніть «Відкрити»", "Drop a PDF, DOCX or PPTX here or click Open"),
    ("original", "Оригінал", "Original"),
    ("translated", "Переклад", "Translation"),
    ("page", "Сторінка", "Page"),
    ("filter", "Пошук", "Search"),
    ("only_untranslated", "Лише неперекладені", "Untranslated only"),
    ("show_locked", "Показати заблоковані", "Show locked"),
    ("translate_block", "Перекладати блок", "Translate block"),
    ("yes", "так", "yes"),
    ("no", "ні", "no"),
    ("ask", "уточнити", "ask"),
    ("lock", "Блокувати", "Lock"),
    ("unlock", "Розблокувати", "Unlock"),
    ("tags", "Теги", "Tags"),
    ("style", "Стиль", "Style"),
    ("no_tm", "Немає збігів у пам'яті перекладів", "No translation memory matches"),
    ("no_terms", "Терміни з обраних глосаріїв не знайдено", "No terms from the selected glossaries"),
    ("insert", "Вставити", "Insert"),
    ("working", "Виконується…", "Working…"),
    ("words", "слів", "words"),
    ("segments", "сегментів", "segments"),
    ("tags_bad", "Теги не збігаються з джерелом", "Tags do not match the source"),
    ("api_key", "Ключ API", "API key"),
    ("model", "Модель", "Model"),
    ("refresh_models", "Оновити список моделей", "Refresh model list"),
    ("base_url", "Адреса сервера", "Server URL"),
    ("deepl_glossary", "Глосарій DeepL (ID)", "DeepL glossary (ID)"),
    ("languages", "Мовна пара", "Language pair"),
    ("quotes", "Політика лапок", "Quote policy"),
    ("tm_threshold", "Поріг показу TM, %", "TM display threshold, %"),
    ("tm_auto", "Вставляти автоматично від", "Auto-insert from"),
    ("protect_numbers", "Захищати числа (91.4 → 91,4)", "Protect numbers (91.4 → 91,4)"),
    ("dnt", "Не перекладати (по рядку)", "Do not translate (one per line)"),
    ("font_override", "Шрифт для PDF (TTF/OTF)", "Font for PDF (TTF/OTF)"),
    ("pdfium_dir", "Тека з pdfium.dll", "Folder with pdfium.dll"),
    ("translate_ask", "Перекладати колонтитули («уточнити»)", "Translate headers/footers (\"ask\")"),
    ("ui_lang", "Мова інтерфейсу", "Interface language"),
    ("close", "Закрити", "Close"),
    ("browse", "Огляд…", "Browse…"),
    ("use_glossaries", "Глосарії для перекладу (порядок = пріоритет)", "Glossaries for translation (order = priority)"),
    ("create", "Створити", "Create"),
    ("name", "Назва", "Name"),
    ("category", "Категорія (шлях через /)", "Category (path with /)"),
    ("kind", "Тип", "Kind"),
    ("add_term", "Додати термін", "Add term"),
    ("import_csv", "Імпорт CSV/TSV", "Import CSV/TSV"),
    ("export_tbx", "Експорт TBX", "Export TBX"),
    ("verified", "перевірено", "verified"),
    ("unverified", "неперевірено", "unverified"),
    ("conflicts", "Конфлікти злиття", "Merge conflicts"),
    ("qa_report", "Звіт QA", "QA report"),
    ("open_html", "Відкрити HTML-звіт", "Open HTML report"),
    ("events", "Журнал аудиту", "Audit log"),
    ("chain_ok", "Хеш-ланцюг цілісний", "Hash chain intact"),
    ("chain_bad", "Хеш-ланцюг порушено на події", "Hash chain broken at event"),
    (
        "pdfium_missing",
        "PDFium не знайдено: PDF недоступні. Покладіть pdfium.dll поруч із tdcat-gui.exe.",
        "PDFium not found: PDF disabled. Put pdfium.dll next to tdcat-gui.exe.",
    ),
    ("built", "Зібрано", "Built"),
    ("open_folder", "Відкрити теку", "Open folder"),
    ("open_file", "Відкрити файл", "Open file"),
    ("segment_history", "Історія сегмента", "Segment history"),
    (
        "provider_sees",
        "Провайдер бачить лише текст сегментів з непрозорими тегами; стилі, координати й файл лишаються локально.",
        "The provider only sees segment text with opaque tags; styles, coordinates and the file stay local.",
    ),
    ("error", "Помилка", "Error"),
    ("exchange", "Обмін", "Exchange"),
    ("block", "Блок", "Block"),
    ("tagline", "Переклад PDF, DOCX і PPTX зі збереженням верстки", "Layout-preserving translation of PDF, DOCX and PPTX"),
    ("seg_history", "Історія", "History"),
    ("st_short", "Ст.", "St."),
    ("st_not", "не перекладено", "not translated"),
    ("st_tr", "перекладено", "translated"),
    ("st_rev", "перевірено", "reviewed"),
    ("st_app", "затверджено", "approved"),
    ("st_rej", "відхилено", "rejected"),
];

pub fn t(lang: Lang, key: &str) -> &'static str {
    for (k, uk, en) in T {
        if *k == key {
            return match lang {
                Lang::Uk => uk,
                Lang::En => en,
            };
        }
    }
    "?"
}
