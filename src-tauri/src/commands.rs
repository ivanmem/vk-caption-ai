use base64::{engine::general_purpose, Engine as _};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Manager, State, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_store::StoreExt;

use crate::llm::{self, LmConfig, LmProvider, DEFAULT_STRATA_BASE_URL, DEFAULT_STRATA_MODEL};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub vk_token: String,
    pub vk_album_id: String,
    pub vk_owner_id: String,
    /// Какую модель спрашивать: LM Studio или Strata
    #[serde(default)]
    pub provider: LmProvider,
    pub lmstudio_model: String,
    #[serde(default)]
    pub lmstudio_token: String,
    /// Strata: базовый адрес OpenAI-совместимого API. Стандартный захардкожен,
    /// но в настройках можно указать другой
    #[serde(default = "default_strata_base_url")]
    pub strata_base_url: String,
    #[serde(default)]
    pub strata_token: String,
    #[serde(default = "default_strata_model")]
    pub strata_model: String,
    #[serde(default)]
    pub process_with_caption: bool,
    #[serde(default = "default_true")]
    pub rev_order: bool,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    #[serde(default = "default_image_mode")]
    pub image_transmission_mode: String,
    #[serde(default)]
    pub lmstudio_integrations: String,
}

fn default_temperature() -> f32 {
    1.1
}

fn default_image_mode() -> String {
    "direct".to_string()
}

fn default_strata_base_url() -> String {
    DEFAULT_STRATA_BASE_URL.to_string()
}

fn default_strata_model() -> String {
    DEFAULT_STRATA_MODEL.to_string()
}

fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            vk_token: String::new(),
            vk_album_id: String::new(),
            vk_owner_id: String::new(),
            provider: LmProvider::default(),
            lmstudio_model: "zai-org/glm-4.6v-flash".to_string(),
            lmstudio_token: String::new(),
            strata_base_url: DEFAULT_STRATA_BASE_URL.to_string(),
            strata_token: String::new(),
            strata_model: DEFAULT_STRATA_MODEL.to_string(),
            process_with_caption: false,
            rev_order: true,
            temperature: 1.1,
            image_transmission_mode: "direct".to_string(),
            lmstudio_integrations: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhotoSize {
    pub url: String,
    pub width: u32,
    pub height: u32,
    #[serde(rename = "type")]
    pub size_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhotoTask {
    pub id: u64,
    pub owner_id: i64,
    pub album_id: u64,
    pub image_url: String,
    /// Маленький размер для списка и превью: тянуть ради строки в 64 пикселя
    /// полноразмерное фото — лишний трафик и повод для антифрода VK
    pub thumb_url: String,
    pub caption: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct AppState {
    pub settings: Mutex<AppSettings>,
    /// Пересоздаётся на старте под User-Agent вебвью: токен добыт в этом же
    /// вебвью, и запросы к VK должны уходить от того же клиента
    pub http: Mutex<Client>,
    /// Последняя скачанная картинка (url, data-url): одно и то же фото уходит в модель
    /// несколько раз — генерация, ревью, перегенерация
    pub last_image: Mutex<Option<(String, String)>>,
}

/// reqwest без этого не шлёт User-Agent вовсе, а безымянный клиент, выкачивающий
/// альбом и правящий описания, антифрод VK принимает за угон аккаунта.
const USER_AGENT: &str = concat!(
    "VKCaptionAI/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/ivanmem/vk-caption-ai)"
);

fn build_client(user_agent: &str) -> Client {
    // Таймауты явные: без них запрос к неотвечающему серверу висит вечно.
    // Общий таймаут большой, потому что локальный vision-инференс может идти минутами.
    Client::builder()
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(600))
        .build()
        .unwrap_or_else(|_| Client::new())
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            settings: Mutex::new(AppSettings::default()),
            http: Mutex::new(build_client(USER_AGENT)),
            last_image: Mutex::new(None),
        }
    }
}

impl AppState {
    pub fn client(&self) -> Client {
        match self.http.lock() {
            Ok(c) => c.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

/// Фронт отдаёт navigator.userAgent вебвью, чтобы запросы к VK шли от того же
/// клиента, в котором пользователь входил в аккаунт.
#[tauri::command]
pub fn set_user_agent(state: State<AppState>, user_agent: String) -> Result<(), String> {
    let mut client = state.http.lock().map_err(|e| e.to_string())?;
    *client = build_client(&user_agent);
    Ok(())
}

#[tauri::command]
pub fn get_settings(state: State<AppState>) -> Result<AppSettings, String> {
    let settings = state.settings.lock().map_err(|e| e.to_string())?;
    Ok(settings.clone())
}

#[tauri::command]
pub fn save_settings(app: AppHandle, state: State<AppState>, settings: AppSettings) -> Result<(), String> {
    // Сначала диск, потом память: если запись не удалась, фронт и Rust остаются
    // на одних и тех же старых значениях, а ошибка видна в UI
    if let Some(store) = app.get_store("settings") {
        let json = serde_json::to_value(&settings).map_err(|e| e.to_string())?;
        store.set("app_settings", json);
        store
            .save()
            .map_err(|e| format!("Не удалось сохранить настройки на диск: {e}"))?;
    } else {
        // Плагин store подключён всегда: сюда попадаем только при сбое инициализации.
        // Консоли у GUI-процесса нет, это лог для разработчика.
        eprintln!("[settings] store недоступен, настройки применены только на эту сессию");
    }

    let mut current = state.settings.lock().map_err(|e| e.to_string())?;
    *current = settings;
    Ok(())
}

/// Коды VK, которые однозначно означают проблему с токеном, а не с лимитами или доступом.
const VK_AUTH_ERROR_CODES: [i64; 4] = [5, 17, 27, 28];

const VK_AUTH_HINT: &str = "Откройте Настройки, проверьте VK Token и нажмите «Сохранить»: запросы уходят с токеном из последнего сохранения, а не с тем, что набран в поле.";

#[tauri::command]
pub async fn load_photos_without_caption(state: State<'_, AppState>) -> Result<Vec<PhotoTask>, String> {
    let (vk_token, album_id, owner_id, process_with_caption, rev_order) = {
        let s = state.settings.lock().map_err(|e| e.to_string())?;
        (s.vk_token.clone(), s.vk_album_id.clone(), s.vk_owner_id.clone(), s.process_with_caption, s.rev_order)
    };

    if vk_token.is_empty() {
        return Err("VK Token не заполнен. Перейдите в Настройки и сохраните токен.".to_string());
    }
    if album_id.is_empty() {
        return Err("Album ID не заполнен. Перейдите в Настройки и сохраните ID альбома.".to_string());
    }

    let client = state.client();

    // VK отдаёт не больше 1000 фото за запрос: забираем все страницы, иначе
    // альбом больше тысячи теряет середину
    let mut items: Vec<serde_json::Value> = Vec::new();
    let mut total_count = 0u64;
    let mut offset = 0u64;

    loop {
        let mut params = vec![
            ("album_id", album_id.clone()),
            ("access_token", vk_token.clone()),
            ("v", "5.131".to_string()),
            ("count", "1000".to_string()),
            ("offset", offset.to_string()),
        ];
        if !owner_id.is_empty() {
            params.push(("owner_id", owner_id.clone()));
        }

        let resp = client
            .get("https://api.vk.com/method/photos.get")
            .query(&params)
            .send()
            .await
            .map_err(|e| format!("Ошибка соединения с VK: {}", e))?;

        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("Ошибка парсинга ответа VK: {}", e))?;

        if let Some((code, msg)) = vk_error_parts(&json) {
            return Err(vk_error_message(&client, &vk_token, code, &msg).await);
        }

        let page = json["response"]["items"]
            .as_array()
            .ok_or_else(|| "Неверный формат ответа VK".to_string())?
            .clone();
        total_count = json["response"]["count"].as_u64().unwrap_or(total_count);

        let fetched = page.len() as u64;
        items.extend(page);
        offset += fetched;

        if fetched == 0 || offset >= total_count {
            break;
        }
    }

    // Порядок задаём явно: чекбокс «сначала новые» должен что-то менять,
    // а не зависеть от трактовки rev сервером
    items.sort_by_key(|item| item["date"].as_i64().unwrap_or(0));
    if rev_order {
        items.reverse();
    }

    let total = items.len();
    let mut photos = Vec::new();
    let mut skipped_no_sizes = 0usize;

    for item in items {
        let text = item["text"].as_str().unwrap_or("");
        if process_with_caption || text.trim().is_empty() {
            let sizes: Vec<PhotoSize> = item["sizes"].as_array().map(|arr| {
                arr.iter().filter_map(|sz| {
                    Some(PhotoSize {
                        url: sz["url"].as_str()?.to_string(),
                        width: sz["width"].as_u64()? as u32,
                        height: sz["height"].as_u64()? as u32,
                        size_type: sz["type"].as_str().map(String::from),
                    })
                }).collect()
            }).unwrap_or_default();

            let image_url = get_optimal_size(&sizes);
            let thumb_url = get_thumb_size(&sizes);
            if image_url.is_empty() && thumb_url.is_empty() {
                skipped_no_sizes += 1;
                // В логе только id и альбом: без пути и URL
                println!(
                    "[vk] фото {} из альбома {} без доступных размеров, пропущено",
                    item["id"], item["album_id"]
                );
                continue;
            }

            photos.push(PhotoTask {
                id: item["id"].as_u64().unwrap_or(0),
                owner_id: item["owner_id"].as_i64().unwrap_or(0),
                album_id: item["album_id"].as_u64().unwrap_or(0),
                image_url,
                thumb_url,
                caption: text.to_string(),
                status: "pending".into(),
                error: None,
            });
        }
    }

    if photos.is_empty() && total > 0 {
        return Err(if skipped_no_sizes > 0 {
            format!(
                "Нет фото для обработки: {} без доступных размеров, {} уже с описаниями.",
                skipped_no_sizes,
                total - skipped_no_sizes
            )
        } else {
            format!("Все {} фото в альбоме уже имеют описания.", total_count)
        });
    }

    if total == 0 {
        return Err("Альбом пуст или недоступен. Проверьте Album ID и Owner ID.".to_string());
    }

    Ok(photos)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptionReview {
    pub ok: bool,
    pub comment: String,
}

#[tauri::command]
pub async fn generate_caption(state: State<'_, AppState>, image_url: String, system_prompt: String, user_comment: Option<String>) -> Result<String, String> {
    let cfg = LmConfig::load(&state)?;
    let client = state.client();
    let image_content_url = fetch_image_data_url(&state, &image_url, &cfg.image_mode).await?;

    const SYSTEM_RETRY: &str = "Ответ должен быть строго JSON-массивом строк. Ничего кроме этого. Пример: [\"тег1\", \"тег2\"]";

    let base_user_text = match &user_comment {
        Some(c) if !c.trim().is_empty() => format!("Дополнительно: {}\nВнимание: верни ТОЛЬКО JSON-массив.", c),
        _ => "Внимание: верни ТОЛЬКО JSON-массив.".to_string(),
    };

    let mut last_caption = String::new();

    for attempt in 1u8..=3 {
        let system_msg = if attempt > 1 {
            SYSTEM_RETRY.to_string()
        } else {
            system_prompt.clone()
        };

        let mut user_text = if attempt > 1 {
            "Верни только JSON-массив!".to_string()
        } else {
            base_user_text.clone()
        };

        if cfg.image_mode == "mixed" || cfg.image_mode == "path" {
            user_text = format!("{}\n\nURL\\Path images: {}", user_text, image_url);
        }

        let raw = llm::chat(&client, &cfg, &system_msg, &user_text, &image_content_url, &image_url).await?;
        let caption = parse_caption(&raw);

        if !caption.is_empty() {
            return Ok(caption);
        }

        last_caption = caption;
    }

    Ok(last_caption)
}

/// Второй проход по готовому описанию: модель проверяет его по тем же правилам
/// и, если что-то не так, пишет замечание — им же мы запускаем перегенерацию.
#[tauri::command]
pub async fn review_caption(
    state: State<'_, AppState>,
    image_url: String,
    caption: String,
    system_prompt: String,
    review_prompt: String,
    temperature: f32,
) -> Result<CaptionReview, String> {
    // Ревью должно быть предсказуемым, поэтому температура своя, не как у генерации
    let cfg = LmConfig::load(&state)?.with_overrides(None, Some(temperature));
    let client = state.client();
    let image_content_url = fetch_image_data_url(&state, &image_url, &cfg.image_mode).await?;

    // Храним описание построчно, без скобок, поэтому для ревью собираем обратно в JSON-массив:
    // иначе редактор каждый раз придирается к формату
    let caption_json = format!("[{}]", caption.trim().trim_matches(|c| c == '[' || c == ']'));

    let mut user_text = format!(
        "Правила, по которым составлялось описание:\n{}\n\nПредложенное описание:\n{}\n\nВерни ТОЛЬКО JSON-объект: {{\"ok\": true}} или {{\"ok\": false, \"comment\": \"что именно исправить\"}}.",
        system_prompt, caption_json
    );

    if cfg.image_mode == "mixed" || cfg.image_mode == "path" {
        user_text = format!("{}\n\nURL\\Path images: {}", user_text, image_url);
    }

    let raw = llm::chat(&client, &cfg, &review_prompt, &user_text, &image_content_url, &image_url).await?;
    println!("[review] ответ модели: {}", raw);

    let review = parse_review(&raw);
    println!("[review] вердикт ok={} comment={}", review.ok, review.comment);

    Ok(review)
}

#[tauri::command]
pub async fn save_photo_caption(state: State<'_, AppState>, photo_id: u64, owner_id: i64, caption: String) -> Result<(), String> {
    let vk_token = { let s = state.settings.lock().map_err(|e| e.to_string())?; s.vk_token.clone() };
    let client = state.client();
    let params = [("photo_id", photo_id.to_string()), ("owner_id", owner_id.to_string()), ("caption", caption), ("access_token", vk_token.clone()), ("v", "5.131".to_string())];
    let resp = client.post("https://api.vk.com/method/photos.edit").form(&params).send().await.map_err(|e| e.to_string())?;
    let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if let Some((code, msg)) = vk_error_parts(&json) {
        return Err(vk_error_message(&client, &vk_token, code, &msg).await);
    }
    Ok(())
}

/// Список моделей для подсказок в поле «Модель». Провайдер, адрес и токен приходят
/// из формы настроек: их могли сменить и не нажать «Сохранить».
#[tauri::command]
pub async fn list_models(
    state: State<'_, AppState>,
    provider: LmProvider,
    base_url: Option<String>,
    token: Option<String>,
) -> Result<Vec<String>, String> {
    let cfg = {
        let s = state.settings.lock().map_err(|e| e.to_string())?;
        LmConfig::for_browsing(&s, provider, base_url.as_deref(), token.as_deref())
    };

    let client = state.client();
    llm::list_models(&client, &cfg).await
}

/// Скачивает картинку и кодирует её в data-URL. В режиме "path" модель получает только ссылку.
/// Последний результат держим в памяти: ревью и перегенерация просят то же самое фото.
async fn fetch_image_data_url(state: &State<'_, AppState>, image_url: &str, image_mode: &str) -> Result<String, String> {
    if image_mode == "path" {
        return Ok(String::new());
    }

    {
        let cached = state.last_image.lock().map_err(|e| e.to_string())?;
        if let Some((url, data)) = cached.as_ref() {
            if url == image_url {
                println!("[lm] картинка взята из кэша: {}", image_url);
                return Ok(data.clone());
            }
        }
    }

    let resp = state.client().get(image_url).send().await
        .map_err(|e| format!("Не удалось скачать картинку: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("Не удалось скачать картинку: HTTP {status}"));
    }

    // Тип берём из ответа: VK отдаёт jpeg, но полагаться на это нельзя
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.starts_with("image/"))
        .unwrap_or("image/jpeg")
        .to_string();
    let bytes = resp.bytes().await.map_err(|e| format!("Не удалось прочитать картинку: {e}"))?;
    let data_url = format!("data:{content_type};base64,{}", general_purpose::STANDARD.encode(&bytes));

    let mut cached = state.last_image.lock().map_err(|e| e.to_string())?;
    *cached = Some((image_url.to_string(), data_url.clone()));

    Ok(data_url)
}

/// Разбирает вердикт ревью. Непонятный ответ не должен останавливать конвейер,
/// поэтому считаем описание принятым.
fn parse_review(raw: &str) -> CaptionReview {
    let Some(value) = extract_json_object(raw) else {
        println!("[review] ответ не разобран, описание принято без замечаний");
        return CaptionReview { ok: true, comment: String::new() };
    };

    let comment = value["comment"].as_str().unwrap_or("").trim().to_string();
    let ok = value["ok"].as_bool().unwrap_or(comment.is_empty());

    if !ok && comment.is_empty() {
        return CaptionReview {
            ok,
            comment: "Описание не прошло проверку. Составь другое, строго по правилам.".to_string(),
        };
    }

    CaptionReview { ok, comment }
}

/// Вытаскивает вердикт из ответа модели, даже если вокруг него есть рассуждения или Markdown.
/// Модели с thinking ставят фигурные скобки и до самого вердикта, поэтому пробуем разобрать
/// объект от каждой открывающей скобки и берём первый, похожий на вердикт.
fn extract_json_object(raw: &str) -> Option<serde_json::Value> {
    for (start, _) in raw.match_indices('{') {
        let mut objects = serde_json::Deserializer::from_str(&raw[start..]).into_iter::<serde_json::Value>();

        if let Some(Ok(value)) = objects.next() {
            if value.get("ok").is_some() || value.get("comment").is_some() {
                return Some(value);
            }
        }
    }

    None
}

/// Достаёт код и текст ошибки из ответа VK.
fn vk_error_parts(json: &serde_json::Value) -> Option<(i64, String)> {
    let err = json.get("error")?;
    let code = err["error_code"].as_i64().unwrap_or(0);
    let msg = err["error_msg"].as_str().unwrap_or("неизвестная ошибка").to_string();
    Some((code, msg))
}

/// Превращает ошибку VK в понятный пользователю текст.
/// Для кодов лимитов (Flood control и прочее) дополнительно проверяет токен: VK отвечает
/// антифлудом в том числе на запросы с протухшим токеном, и настоящая причина теряется.
async fn vk_error_message(client: &Client, token: &str, code: i64, msg: &str) -> String {
    println!("[vk] error_code={} error_msg={}", code, msg);

    if VK_AUTH_ERROR_CODES.contains(&code) {
        return format!("Ошибка авторизации VK ({}): {}. {}", code, msg, VK_AUTH_HINT);
    }

    match code {
        // Эти коды VK отдаёт и на мёртвый токен тоже («token required», антифлуд по протухшему
        // токену), поэтому причину уточняем отдельной проверкой
        6 | 9 | 15 | 29 | 200 => {
            if let Some(auth_code) = vk_token_auth_error(client, token).await {
                return format!(
                    "Ошибка авторизации VK: токен недействителен или устарел (код проверки {}). {}",
                    auth_code, VK_AUTH_HINT
                );
            }

            match code {
                15 | 200 => format!("Нет доступа ({}): {}. Проверьте Album ID и Owner ID в Настройках.", code, msg),
                _ => format!("VK API ошибка {}: {}. Слишком много запросов к VK — подождите немного и повторите.", code, msg),
            }
        }
        100 => format!("VK API ошибка {}: {}. Проверьте Album ID и Owner ID в Настройках.", code, msg),
        _ => format!("VK API ошибка {}: {}", code, msg),
    }
}

/// Проверяет токен лёгким запросом. Возвращает код ошибки авторизации, если токен мёртв.
async fn vk_token_auth_error(client: &Client, token: &str) -> Option<i64> {
    let resp = client
        .get("https://api.vk.com/method/users.get")
        .query(&[("access_token", token), ("v", "5.131")])
        .send()
        .await
        .ok()?;
    let json: serde_json::Value = resp.json().await.ok()?;
    let code = json["error"]["error_code"].as_i64()?;
    println!("[vk] проверка токена users.get -> error_code={}", code);

    VK_AUTH_ERROR_CODES.contains(&code).then_some(code)
}

/// Самый маленький размер не меньше 200 пикселей — на превью в списке этого хватает.
fn get_thumb_size(sizes: &[PhotoSize]) -> String {
    let max_side = |s: &PhotoSize| s.width.max(s.height);

    sizes
        .iter()
        .filter(|s| max_side(s) >= 200)
        .min_by_key(|s| max_side(s))
        .or_else(|| sizes.iter().max_by_key(|s| max_side(s)))
        .map(|s| s.url.clone())
        .unwrap_or_default()
}

fn get_optimal_size(sizes: &[PhotoSize]) -> String {
    if sizes.is_empty() { return String::new(); }
    let max_side = |s: &PhotoSize| s.width.max(s.height);
    let mut sorted = sizes.to_vec();
    sorted.sort_by(|a, b| max_side(b).cmp(&max_side(a)));

    // 1. В диапазоне [768, 1920] — ближайшее к 1280
    let in_range: Vec<&PhotoSize> = sorted.iter().filter(|s| max_side(s) >= 768 && max_side(s) <= 1920).collect();
    if !in_range.is_empty() {
        return in_range.iter().min_by_key(|s| (max_side(s) as i32 - 1280).abs()).unwrap().url.clone();
    }
    // 2. Всё меньше 768 — берём максимальный
    if max_side(&sorted[0]) < 768 { return sorted[0].url.clone(); }
    // 3. Всё больше 1920 — берём минимально превышающий
    let mut above: Vec<&PhotoSize> = sorted.iter().filter(|s| max_side(s) > 1920).collect();
    above.sort_by_key(|s| max_side(s));
    above.first().map(|s| s.url.clone()).unwrap_or_else(|| sorted.last().unwrap().url.clone())
}

fn parse_caption(raw: &str) -> String {
    let items = extract_items(raw);
    if items.is_empty() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }

        // Безопасное ограничение по символам (не по байтам!), чтобы не упасть на русских буквах
        return json_quote(&trimmed.chars().take(100).collect::<String>());
    }

    items.iter().map(|s| json_quote(s)).collect::<Vec<_>>().join(",\n")
}

/// Строка как JSON-литерал: кавычки, бэкслэши и переводы строк не ломают ревью,
/// которое собирает описание обратно в JSON-массив.
fn json_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// Максимум по промпту: текст + 3 тега + имя персонажа + эмодзи
const MAX_ITEMS: usize = 6;

fn extract_items(raw: &str) -> Vec<String> {
    let svc: &[&str] = &["текст", "подсказка", "prompt", "hint", "image", "description", "жанр", "аниме", "стиль", "объект", "цвет", 
        "text", "tags", "tag", "теги", "тег", "описание", "caption", "игра", "скриншот", "диалог", "персонаж", "фон", "фото", "изображение", "рисунок", "комната", "интерьер", "окно", "текстом"];

    // Пробуем честный JSON-массив
    let mut depth = 0i32;
    let mut start = None;
    let chars: Vec<char> = raw.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '[' { if depth == 0 { start = Some(i); } depth += 1; }
        else if c == ']' {
            // Случайная закрывающая скобка до массива не должна ломать поиск
            if depth == 0 { continue; }
            depth -= 1;
            if depth == 0 {
                if let Some(s) = start {
                    let slice: String = chars[s..=i].iter().collect();
                    if let Ok(parsed) = serde_json::from_str::<Vec<String>>(&slice) {
                        let mut seen = std::collections::HashSet::new();
                        return parsed.into_iter()
                            .filter(|t| !t.trim().is_empty() && !svc.contains(&t.to_lowercase().trim()))
                            .filter(|t| seen.insert(t.to_lowercase()))
                            .take(MAX_ITEMS).collect();
                    }
                }
            }
        }
    }

    // Fallback: извлекаем строки в двойных кавычках
    let mut items: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Простой парсер по парам кавычек ASCII
    let mut in_quote = false;
    let mut cur = String::new();
    for c in raw.chars() {
        if c == '"' {
            if in_quote {
                let t = cur.trim().to_string();
                if !t.is_empty() && !svc.contains(&t.to_lowercase().as_str()) && seen.insert(t.clone()) {
                    items.push(t);
                }
                cur = String::new();
                in_quote = false;
            } else {
                in_quote = true;
            }
        } else if in_quote {
            cur.push(c);
        }
    }
    items.into_iter().take(MAX_ITEMS).collect()
}

/// Токен из redirect_uri: VK кладёт его во фрагмент (`#access_token=...`),
/// а отказ в доступе возвращает и в query (`?error=...`)
fn token_from_redirect(url: &Url) -> Result<String, String> {
    let raw = match url.fragment() {
        Some(fragment) if !fragment.is_empty() => fragment,
        _ => url.query().unwrap_or_default(),
    };
    // Разбираем через Url: он сам раскодирует %XX и «+» в тексте ошибки
    let parsed = Url::parse(&format!("http://local/?{raw}")).map_err(|e| e.to_string())?;

    let mut token = None;
    let mut error = None;
    let mut description = None;
    for (key, value) in parsed.query_pairs() {
        match key.as_ref() {
            "access_token" => token = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            "error_description" => description = Some(value.into_owned()),
            _ => {}
        }
    }

    token.ok_or_else(|| {
        description
            .or(error)
            .unwrap_or_else(|| "VK не вернул токен".to_string())
    })
}

/// Ссылка ровно как у vkhost: display=page, числовой scope (photos 4 + offline 65536)
/// и никакого v — с v VK ID отвечает «Unknown method passed».
fn vk_auth_url(client_id: &str) -> Result<Url, String> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return Err("Укажите ID приложения VK".to_string());
    }

    let mut url = Url::parse("https://oauth.vk.com/authorize").map_err(|e| e.to_string())?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("scope", "65540")
        .append_pair("redirect_uri", "https://oauth.vk.com/blank.html")
        .append_pair("display", "page")
        .append_pair("response_type", "token")
        .append_pair("revoke", "1");

    Ok(url)
}

/// Вход во ВКонтакте прямо в приложении: токен выдаётся тому же вебвью, чей
/// User-Agent потом уходит в запросы к API, поэтому сессия выглядит цельной.
#[tauri::command]
pub async fn vk_login(app: AppHandle, client_id: String) -> Result<String, String> {
    let auth_url = vk_auth_url(&client_id)?;

    let (tx, rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let tx = std::sync::Arc::new(Mutex::new(Some(tx)));
    let tx_nav = tx.clone();

    // Форма входа VK ID внутри authorize падает с «Unknown method passed», поэтому
    // сперва обычный vk.com: как только он пустит в ленту, уводим окно на авторизацию
    let start_url = Url::parse("https://vk.com/").map_err(|e| e.to_string())?;
    let app_nav = app.clone();
    let redirected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    // Окно от прошлой попытки могло не успеть закрыться: build с тем же label упадёт
    if let Some(existing) = app.get_webview_window("vk-login") {
        let _ = existing.destroy();
    }

    let window = WebviewWindowBuilder::new(&app, "vk-login", WebviewUrl::External(start_url))
        .title("Вход ВКонтакте")
        .inner_size(760.0, 800.0)
        .on_navigation(move |url| {
            if url.path().ends_with("/blank.html") {
                if let Ok(mut slot) = tx_nav.lock() {
                    if let Some(tx) = slot.take() {
                        let _ = tx.send(token_from_redirect(url));
                    }
                }

                return false;
            }

            // Лента открывается только залогиненному — значит можно просить токен
            let host = url.host_str().unwrap_or_default();
            let logged_in = (host.ends_with("vk.com") || host.ends_with("vk.ru"))
                && url.path().starts_with("/feed");
            if logged_in && !redirected.swap(true, std::sync::atomic::Ordering::SeqCst) {
                if let Some(window) = app_nav.get_webview_window("vk-login") {
                    let _ = window.navigate(auth_url.clone());
                }
            }

            true
        })
        .build()
        .map_err(|e| e.to_string())?;

    window.on_window_event(move |event| {
        if !matches!(event, WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed) {
            return;
        }

        if let Ok(mut slot) = tx.lock() {
            if let Some(tx) = slot.take() {
                let _ = tx.send(Err("Вход отменён".to_string()));
            }
        }
    });

    let result = rx.await.unwrap_or_else(|_| Err("Вход отменён".to_string()));
    if let Some(window) = app.get_webview_window("vk-login") {
        let _ = window.close();
    }

    result
}

#[cfg(test)]
mod tests {
    use super::{get_optimal_size, get_thumb_size, parse_caption, token_from_redirect, vk_auth_url, Url};

    fn redirect(tail: &str) -> Url {
        Url::parse(&format!("https://oauth.vk.com/blank.html{tail}")).unwrap()
    }

    #[test]
    fn fragment_parsing() {
        assert_eq!(
            token_from_redirect(&redirect("#access_token=vk1.a.x&expires_in=0&user_id=1")).unwrap(),
            "vk1.a.x"
        );
        assert_eq!(
            token_from_redirect(&redirect("#error=access_denied&error_description=User+denied"))
                .unwrap_err(),
            "User denied"
        );
        // Отказ VK умеет возвращать и в query, с процентным кодированием
        assert_eq!(
            token_from_redirect(&redirect("?error_description=%D0%9E%D1%82%D0%BA%D0%B0%D0%B7"))
                .unwrap_err(),
            "Отказ"
        );
        assert!(token_from_redirect(&redirect("")).is_err());
    }

    #[test]
    fn auth_url_escapes_client_id() {
        let url = vk_auth_url("1&2").unwrap();
        assert!(url.query().unwrap().contains("client_id=1%262"));

        let url = vk_auth_url("6287487").unwrap();
        let client_id = url
            .query_pairs()
            .find(|(key, _)| key == "client_id")
            .unwrap()
            .1;
        assert_eq!(client_id, "6287487");
    }

    #[test]
    fn caption_items_are_json_quoted() {
        let out = parse_caption(r#"["он сказал \"да\"", "строка\nвторая"]"#);
        let parsed: Vec<String> = serde_json::from_str(&format!("[{out}]")).unwrap();
        assert_eq!(parsed, vec!["он сказал \"да\"", "строка\nвторая"]);
    }

    #[test]
    fn empty_size_list_does_not_panic() {
        assert_eq!(get_optimal_size(&[]), "");
        assert_eq!(get_thumb_size(&[]), "");
    }
}
