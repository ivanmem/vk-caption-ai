use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::{AppSettings, AppState};

/// LM Studio всегда сидит на этом порту, его адрес не настраивается
const LMSTUDIO_BASE_URL: &str = "http://localhost:1234";

/// Стандартный адрес Strata, в настройках можно указать другой
pub const DEFAULT_STRATA_BASE_URL: &str = "http://127.0.0.1:47831/v1";

/// Проверенная vision-модель Strata, с неё начинаем
pub const DEFAULT_STRATA_MODEL: &str = "swift-iq3_s";

/// LM Studio (свой API `/api/v1/chat`) или Strata
/// (OpenAI-совместимый `/v1/chat/completions`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LmProvider {
    #[default]
    LmStudio,
    Strata,
}

impl LmProvider {
    /// Как называть провайдер в ошибках и логах
    fn label(self) -> &'static str {
        match self {
            Self::LmStudio => "LM Studio",
            Self::Strata => "Strata",
        }
    }
}

/// Что нужно одному запросу к модели: адрес, модель, температура, токен и способ
/// передать картинку. Поле «Интеграции» - параметр запроса LM Studio; Strata
/// подключает MCP сама на своей стороне, как OpenCode.
#[derive(Debug, Clone)]
pub struct LmConfig {
    pub provider: LmProvider,
    /// Strata: базовый адрес вида `http://127.0.0.1:порт/v1`, у LM Studio он постоянный
    pub base_url: String,
    pub model: String,
    pub temperature: f32,
    pub image_mode: String,
    pub token: String,
    pub integrations: String,
}

impl LmConfig {
    pub fn load(state: &State<'_, AppState>) -> Result<Self, String> {
        let s = state.settings.lock().map_err(|e| e.to_string())?;
        Ok(Self::from_settings(&s))
    }

    pub fn from_settings(s: &AppSettings) -> Self {
        Self::with_target(s, s.provider, None, None)
    }

    /// Настройки для списка моделей: провайдер, адрес и токен приходят из формы
    /// настроек, которую могли поменять и не нажать «Сохранить».
    pub fn for_browsing(s: &AppSettings, provider: LmProvider, base_url: Option<&str>, token: Option<&str>) -> Self {
        Self::with_target(s, provider, base_url, token)
    }

    /// Модель и температура по требованию Organizer'а: общие настройки остаются нетронутыми
    #[must_use]
    pub fn with_overrides(mut self, model: Option<String>, temperature: Option<f32>) -> Self {
        if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
            self.model = model;
        }
        if let Some(temperature) = temperature {
            self.temperature = temperature;
        }

        self
    }

    fn with_target(s: &AppSettings, provider: LmProvider, base_url: Option<&str>, token: Option<&str>) -> Self {
        let (base_url, token, model) = match provider {
            LmProvider::LmStudio => (
                LMSTUDIO_BASE_URL.to_string(),
                s.lmstudio_token.trim().to_string(),
                s.lmstudio_model.clone(),
            ),
            LmProvider::Strata => (
                strata_base(base_url.filter(|v| !v.trim().is_empty()).unwrap_or(&s.strata_base_url)),
                // Ключ вставляют из окна Strata копированием: хвостовые пробелы и
                // переводы строк лишают запрос авторизации, а ошибка выглядит как «неверный ключ»
                token.unwrap_or(&s.strata_token).trim().to_string(),
                s.strata_model.clone(),
            ),
        };

        Self {
            provider,
            base_url,
            model,
            temperature: s.temperature,
            image_mode: s.image_transmission_mode.clone(),
            token,
            integrations: s.lmstudio_integrations.clone(),
        }
    }

    fn chat_url(&self) -> String {
        match self.provider {
            LmProvider::LmStudio => format!("{}/api/v1/chat", self.base_url),
            LmProvider::Strata => format!("{}/chat/completions", self.base_url),
        }
    }

    fn models_url(&self) -> String {
        match self.provider {
            LmProvider::LmStudio => format!("{}/v1/models", self.base_url),
            LmProvider::Strata => format!("{}/models", self.base_url),
        }
    }

    /// Токен провайдера, если он задан
    fn auth(&self, req: RequestBuilder) -> RequestBuilder {
        if self.token.is_empty() {
            req
        } else {
            req.bearer_auth(&self.token)
        }
    }
}

/// Strata: адрес вида `http://хост:порт/v1`. Вставленный без `/v1` и со слэшем на конце
/// приводим к нему же, пустой адрес — дефолтный.
fn strata_base(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/').to_string();

    if trimmed.is_empty() {
        return DEFAULT_STRATA_BASE_URL.to_string();
    }

    if trimmed.ends_with("/v1") {
        trimmed
    } else {
        format!("{trimmed}/v1")
    }
}

/// Один запрос к модели. `image_data_url` пуст — картинку не шлём; `image_url` — ссылка
/// или путь к картинке: Strata умеет скачивать её сама, LM Studio читает только путь из текста.
pub async fn chat(
    client: &Client,
    cfg: &LmConfig,
    system_prompt: &str,
    user_text: &str,
    image_data_url: &str,
    image_url: &str,
) -> Result<String, String> {
    let body = match cfg.provider {
        LmProvider::LmStudio => lmstudio_body(cfg, system_prompt, user_text, image_data_url)?,
        LmProvider::Strata => openai_body(cfg, system_prompt, user_text, image_data_url, image_url),
    };

    let provider = cfg.provider.label();
    let resp = cfg
        .auth(client.post(cfg.chat_url()).json(&body))
        .send()
        .await
        .map_err(|e| format!("Ошибка соединения с {provider}: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.map_err(|e| format!("Не удалось прочитать ответ {provider}: {e}"))?;
    println!("[llm] {provider} status={} body={}", status, truncate_for_log(&text, 1500));

    if !status.is_success() {
        return Err(format!("{provider} вернул HTTP {}: {}", status, truncate_for_log(&text, 500)));
    }

    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("Не JSON в ответе {provider} ({}): {}", truncate_for_log(&text, 500), e))?;

    Ok(match cfg.provider {
        LmProvider::LmStudio => collect_output(&json),
        LmProvider::Strata => json["choices"][0]["message"]["content"].as_str().unwrap_or_default().to_string(),
    })
}

/// Список моделей провайдера — подсказки в поле «Модель»
pub async fn list_models(client: &Client, cfg: &LmConfig) -> Result<Vec<String>, String> {
    let provider = cfg.provider.label();
    let resp = cfg
        .auth(client.get(cfg.models_url()))
        .send()
        .await
        .map_err(|e| format!("Ошибка соединения с {provider}: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.map_err(|e| format!("Не удалось прочитать ответ {provider}: {e}"))?;

    if !status.is_success() {
        return Err(format!("{provider} вернул HTTP {}: {}", status, truncate_for_log(&text, 300)));
    }

    let models: ModelsResponse = serde_json::from_str(&text)
        .map_err(|e| format!("Не JSON в ответе {provider} ({}): {}", truncate_for_log(&text, 300), e))?;

    Ok(models.data.into_iter().map(|m| m.id).collect())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModelInfo {
    id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModelsResponse {
    data: Vec<ModelInfo>,
}

fn lmstudio_body(cfg: &LmConfig, system_prompt: &str, user_text: &str, image_data_url: &str) -> Result<serde_json::Value, String> {
    let mut input = vec![serde_json::json!({"type": "text", "content": user_text})];
    if !image_data_url.is_empty() {
        input.push(serde_json::json!({"type": "image", "data_url": image_data_url}));
    }

    let mut body = serde_json::json!({
        "model": &cfg.model,
        "system_prompt": system_prompt,
        "input": input,
        "temperature": cfg.temperature,
    });

    if !cfg.integrations.trim().is_empty() {
        body["integrations"] = parse_integrations(&cfg.integrations)?;
    }

    Ok(body)
}

/// Поле «Интеграции» — JSON-массив MCP-инструментов LM Studio
fn parse_integrations(raw: &str) -> Result<serde_json::Value, String> {
    let parsed = serde_json::from_str::<serde_json::Value>(raw)
        .map_err(|e| format!("Ошибка парсинга JSON в поле Интеграции: {}\nПроверьте, что все ключи в двойных кавычках!", e))?;

    parsed
        .is_array()
        .then_some(parsed)
        .ok_or_else(|| format!("Поле Интеграции должно быть JSON массивом: {raw}"))
}

fn openai_body(cfg: &LmConfig, system_prompt: &str, user_text: &str, image_data_url: &str, image_url: &str) -> serde_json::Value {
    let mut content = vec![serde_json::json!({"type": "text", "text": user_text})];

    // Strata скачивает картинку сама, но только по http-ссылке: путь на диске ей не подходит.
    // В смешанном режиме отправляем и data-URL, и ссылку.
    if !image_data_url.is_empty() {
        content.push(serde_json::json!({"type": "image_url", "image_url": {"url": image_data_url}}));
    }
    if image_url.starts_with("http") && (image_data_url.is_empty() || cfg.image_mode == "mixed") {
        content.push(serde_json::json!({"type": "image_url", "image_url": {"url": image_url}}));
    }

    serde_json::json!({
        "model": &cfg.model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": content },
        ],
        "temperature": cfg.temperature,
    })
}

/// LM Studio складывает ответ в массив `output`
fn collect_output(json: &serde_json::Value) -> String {
    json["output"]
        .as_array()
        .map(|items| items.iter().filter_map(|item| item["content"].as_str()).collect())
        .unwrap_or_default()
}

/// Ответы модели длинные и с русским текстом: режем по символам, а не по байтам
pub(crate) fn truncate_for_log(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }

    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("…[truncated]");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(provider: LmProvider) -> LmConfig {
        let base_url = match provider {
            LmProvider::LmStudio => LMSTUDIO_BASE_URL.to_string(),
            LmProvider::Strata => "http://127.0.0.1:1234/v1".to_string(),
        };

        LmConfig {
            provider,
            base_url,
            model: "test-model".to_string(),
            temperature: 0.0,
            image_mode: "direct".to_string(),
            token: String::new(),
            integrations: String::new(),
        }
    }

    #[test]
    fn strata_base_is_normalized() {
        assert_eq!(strata_base(""), DEFAULT_STRATA_BASE_URL);
        assert_eq!(strata_base("   "), DEFAULT_STRATA_BASE_URL);
        assert_eq!(strata_base("http://127.0.0.1:47831/v1/"), "http://127.0.0.1:47831/v1");
        assert_eq!(strata_base("http://127.0.0.1:47831"), "http://127.0.0.1:47831/v1");
        assert_eq!(strata_base("http://127.0.0.1:47831/v1"), "http://127.0.0.1:47831/v1");
    }

    #[test]
    fn urls_differ_by_provider() {
        let lm = cfg(LmProvider::LmStudio);
        assert_eq!(lm.chat_url(), "http://localhost:1234/api/v1/chat");
        assert_eq!(lm.models_url(), "http://localhost:1234/v1/models");

        let strata = cfg(LmProvider::Strata);
        assert_eq!(strata.chat_url(), "http://127.0.0.1:1234/v1/chat/completions");
        assert_eq!(strata.models_url(), "http://127.0.0.1:1234/v1/models");
    }

    fn image_urls(cfg: &LmConfig, image_data_url: &str, image_url: &str) -> Vec<String> {
        let body = openai_body(cfg, "system", "text", image_data_url, image_url);
        body["messages"][1]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|part| part["image_url"]["url"].as_str().map(str::to_string))
            .collect()
    }

    #[test]
    fn mixed_mode_sends_both_images() {
        let mut c = cfg(LmProvider::Strata);
        let data = "data:image/jpeg;base64,AAA";
        let link = "https://example.com/a.jpg";

        c.image_mode = "mixed".to_string();
        assert_eq!(image_urls(&c, data, link), vec![data, link]);

        c.image_mode = "direct".to_string();
        assert_eq!(image_urls(&c, data, link), vec![data]);

        c.image_mode = "path".to_string();
        assert_eq!(image_urls(&c, "", link), vec![link]);
        assert!(image_urls(&c, "", "C:\\photo.jpg").is_empty());
    }
}
