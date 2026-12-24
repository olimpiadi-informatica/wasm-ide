use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use futures_util::future::{try_join, try_join_all};
use gloo_timers::future::TimeoutFuture;
use send_wrapper::SendWrapper;

use crate::{
    backend,
    config::{Workspace, WorkspaceDir},
    contest_api::{ContestAPI, ContestStatus, Statement, StatementKind, SubmitStatus, Task},
};

pub struct Cms {
    #[allow(dead_code)]
    path: String,
}

impl Cms {
    pub fn new(path: String) -> Self {
        Self {
            path: path.trim().trim_end_matches('/').to_owned(),
        }
    }

    async fn task_info(&self, task: &str) -> Result<api::TaskListEntry> {
        SendWrapper::new(api::task_list(&self.path))
            .await?
            .into_iter()
            .find(|candidate| candidate.name == task)
            .ok_or_else(|| anyhow!("CMS task not found: {task}"))
    }
}

#[async_trait]
impl ContestAPI for Cms {
    async fn contest_status(&self) -> Result<ContestStatus> {
        SendWrapper::new(api::contest_status(&self.path)).await
    }

    async fn list_tasks(&self) -> Result<Vec<Task>> {
        Ok(SendWrapper::new(api::task_list(&self.path))
            .await?
            .into_iter()
            .map(|task| Task {
                id: task.name,
                name: task.title,
            })
            .collect())
    }

    async fn init_workspace(&self, task: &str, lang: &str) -> Result<Workspace> {
        let extensions = backend::languages()
            .iter()
            .find(|l| l.name == lang)
            .map(|l| l.extensions.clone())
            .ok_or_else(|| anyhow!("Unsupported language: {lang}"))?;

        let task_info = self.task_info(task).await?;

        let (code_names, stdin_names): (Vec<_>, Vec<_>) = task_info.attachments.into_iter().fold(
            (Vec::new(), Vec::new()),
            |(mut code, mut stdin), attachment| {
                let is_code = attachment
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| extensions.iter().any(|e| e == ext));
                let is_stdin = attachment.contains("input") && attachment.ends_with(".txt");

                if is_code {
                    code.push(attachment);
                } else if is_stdin {
                    stdin.push(attachment);
                }
                (code, stdin)
            },
        );

        let fetch_files = |names: Vec<String>| {
            try_join_all(names.into_iter().map(|attachment| async move {
                let data =
                    SendWrapper::new(api::get_attachment(&self.path, task, &attachment)).await?;
                Ok::<_, anyhow::Error>((attachment, data.into()))
            }))
        };

        let (code_entries, stdin_entries) =
            try_join(fetch_files(code_names), fetch_files(stdin_names)).await?;

        let code: WorkspaceDir = code_entries.into_iter().collect();
        let stdin: WorkspaceDir = stdin_entries.into_iter().collect();

        Ok(Workspace { code, stdin })
    }

    async fn task_score(&self, task: &str) -> Result<(f64, f64)> {
        let (task_info, submissions) = try_join(
            self.task_info(task),
            SendWrapper::new(api::submission_list(&self.path, task)),
        )
        .await?;
        let Some(submission) = submissions.last() else {
            return Ok((0.0, task_info.max_public_score));
        };
        let submission =
            SendWrapper::new(api::submission_info(&self.path, task, &submission.id)).await?;
        Ok((
            submission.task_public_score.unwrap_or(0.0),
            task_info.max_public_score,
        ))
    }

    async fn statement(&self, task: &str, locale: &str) -> Result<Option<Statement>> {
        let task_info = self.task_info(task).await?;
        Ok(
            select_statement_lang(&task_info.statements, &task_info.primary_statements, locale)
                .map(|lang_code| Statement {
                    url: build_statement_url(&self.path, task, lang_code),
                    kind: StatementKind::Pdf,
                }),
        )
    }

    async fn submit(
        &self,
        task: &str,
        language: &str,
        _primary_file: &str,
        files: Vec<(String, Vec<u8>)>,
    ) -> Result<SubmitStatus> {
        let lang_ext = backend::languages()
            .iter()
            .find(|l| l.name == language)
            .map(|l| l.extensions[0].clone())
            .ok_or_else(|| anyhow!("Unsupported language: {language}"))?;

        let task_info = self.task_info(task).await?;

        let files_by_name = files
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        let mut submission_files = Vec::new();
        for filename in task_info.submission_format {
            let workspace_name = filename.replace("%l", &lang_ext);
            let Some(content) = files_by_name.get(&workspace_name) else {
                bail!("Missing required CMS submission file: {workspace_name}");
            };
            submission_files.push((filename, workspace_name, content.clone()));
        }

        let submission_id =
            SendWrapper::new(api::submit(&self.path, task, submission_files)).await?;
        let status = loop {
            let submission =
                SendWrapper::new(api::submission_info(&self.path, task, &submission_id)).await?;
            match submission.status {
                api::STATUS_COMPILATION_FAILED => {
                    break SubmitStatus {
                        score: 0.0,
                        message: Some(submission.status_text),
                    };
                }
                api::STATUS_SCORED => {
                    break SubmitStatus {
                        score: submission.public_score.unwrap_or(0.0),
                        message: None,
                    };
                }
                _ => {
                    if let Some(score) = submission.public_score {
                        break SubmitStatus {
                            score,
                            message: None,
                        };
                    }
                }
            }
            SendWrapper::new(TimeoutFuture::new(1000)).await;
        };

        Ok(status)
    }
}

mod api {
    use anyhow::{Result, anyhow};
    use gloo_net::http::Request;
    use gloo_utils::document;
    use js_sys::Uint8Array;
    use serde::Deserialize;
    use wasm_bindgen::JsCast;
    use web_sys::{Blob, FormData, HtmlDocument};

    use crate::{
        contest_api::{ContestPhase, ContestStatus, endpoint_login_url, response_clock_offset_ms},
        util::check_response,
    };

    #[derive(Debug, Deserialize)]
    struct ErrorResponse {
        #[serde(default)]
        error: String,
    }

    pub const STATUS_COMPILATION_FAILED: u8 = 2;
    pub const STATUS_SCORED: u8 = 5;

    #[derive(Debug, Deserialize)]
    struct TaskListResponse {
        tasks: Vec<TaskListEntry>,
    }

    #[derive(Debug, Deserialize)]
    pub struct TaskListEntry {
        pub name: String,
        pub title: String,
        #[serde(default)]
        pub statements: Vec<String>,
        #[serde(default)]
        pub primary_statements: Vec<String>,
        pub attachments: Vec<String>,
        pub submission_format: Vec<String>,
        pub max_public_score: f64,
    }

    #[derive(Debug, Deserialize)]
    struct SubmitResponse {
        id: String,
    }

    #[derive(Debug, Deserialize)]
    pub struct SubmissionListResponse {
        pub list: Vec<SubmissionListEntry>,
    }

    #[derive(Debug, Deserialize)]
    pub struct SubmissionListEntry {
        pub id: String,
    }

    #[derive(Debug, Deserialize)]
    pub struct SubmissionInfo {
        pub status: u8,
        pub status_text: String,
        pub public_score: Option<f64>,
        pub task_public_score: Option<f64>,
    }

    pub async fn task_list(path: &str) -> Result<Vec<TaskListEntry>> {
        let res = Request::get(&format!("{path}/api/task_list"))
            .send()
            .await?;
        check_response(&res, "Failed to fetch CMS task list").await?;
        let res: TaskListResponse = res.json().await?;
        Ok(res.tasks)
    }

    pub async fn contest_status(path: &str) -> Result<ContestStatus> {
        let login_url = endpoint_login_url(path);
        let res = Request::get(&format!("{path}/api/task_list"))
            .send()
            .await?;
        let clock_offset_ms = response_clock_offset_ms(&res);
        if res.ok() {
            return Ok(ContestStatus {
                logged_in: true,
                login_url,
                phase: ContestPhase::Running,
                time: None,
                clock_offset_ms,
            });
        }
        if res.status() == 401 || res.status() == 403 {
            let err_msg = res
                .json::<ErrorResponse>()
                .await
                .map(|e| e.error.to_ascii_lowercase())
                .unwrap_or_default();
            let is_phase_error = err_msg.contains("not open") || err_msg.contains("contest phase");
            return Ok(ContestStatus {
                logged_in: is_phase_error,
                login_url,
                phase: ContestPhase::NotOpen,
                time: None,
                clock_offset_ms,
            });
        }
        check_response(&res, "Failed to fetch CMS contest status").await?;
        unreachable!()
    }

    pub async fn get_attachment(path: &str, task: &str, file: &str) -> Result<Vec<u8>> {
        let res = Request::get(&format!("{path}/tasks/{task}/attachments/{file}"))
            .send()
            .await?;
        check_response(&res, "Failed to get CMS attachment").await?;
        Ok(res.binary().await?)
    }

    pub async fn submit(
        path: &str,
        task: &str,
        files: Vec<(String, String, Vec<u8>)>,
    ) -> Result<String> {
        let form = FormData::new().map_err(|err| anyhow!("Failed to create form data: {err:?}"))?;
        for (field_name, file_name, data) in files {
            let array = js_sys::Array::of1(&Uint8Array::from(data.as_slice()));
            let blob = Blob::new_with_u8_array_sequence(&array)
                .map_err(|err| anyhow!("Failed to create blob: {err:?}"))?;
            form.append_with_blob_and_filename(&field_name, &blob, &file_name)
                .map_err(|err| anyhow!("Failed to append file to form data: {err:?}"))?;
        }

        let xsrf = get_xsrf_cookie()?;
        let res = Request::post(&format!("{path}/api/{task}/submit"))
            .header("X-XSRFToken", &xsrf)
            .body(form)?
            .send()
            .await?;
        check_response(&res, "Failed to submit to CMS").await?;
        let res: SubmitResponse = res.json().await?;
        Ok(res.id)
    }

    pub async fn submission_list(path: &str, task: &str) -> Result<Vec<SubmissionListEntry>> {
        let res = Request::get(&format!("{path}/api/{task}/submission_list"))
            .send()
            .await?;
        check_response(&res, "Failed to fetch CMS submission list").await?;
        let res: SubmissionListResponse = res.json().await?;
        Ok(res.list)
    }

    pub async fn submission_info(path: &str, task: &str, id: &str) -> Result<SubmissionInfo> {
        let res = Request::get(&format!("{path}/tasks/{task}/submissions/{id}"))
            .send()
            .await?;
        check_response(&res, "Failed to fetch CMS submission info").await?;
        let res = res.json().await?;
        Ok(res)
    }

    fn get_xsrf_cookie() -> Result<String> {
        let cookie = document()
            .dyn_into::<HtmlDocument>()
            .map_err(|_| anyhow!("Document is not an HtmlDocument"))?
            .cookie()
            .map_err(|err| anyhow!("Failed to read cookies: {err:?}"))?;
        cookie
            .split("; ")
            .find_map(|entry: &str| entry.strip_prefix("_xsrf="))
            .map(ToString::to_string)
            .ok_or_else(|| anyhow!("CMS XSRF cookie is missing"))
    }
}

fn select_statement_lang<'a>(
    statements: &'a [String],
    primary_statements: &[String],
    locale: &str,
) -> Option<&'a str> {
    if !locale.is_empty()
        && let Some(found) = statements.iter().find(|s| s.as_str() == locale)
    {
        return Some(found.as_str());
    }
    for primary in primary_statements {
        if let Some(found) = statements.iter().find(|s| s.as_str() == primary.as_str()) {
            return Some(found.as_str());
        }
    }
    statements.first().map(String::as_str)
}

fn build_statement_url(path: &str, task: &str, lang_code: &str) -> String {
    let base = path.trim_end_matches('/');
    if lang_code.is_empty() {
        format!("{base}/tasks/{task}/statements/")
    } else {
        format!("{base}/tasks/{task}/statements/{lang_code}/{task}.{lang_code}.pdf")
    }
}

#[cfg(test)]
mod tests {
    use wasm_bindgen_test::wasm_bindgen_test;

    use super::{build_statement_url, select_statement_lang};

    #[wasm_bindgen_test]
    fn statement_lang_prefers_locale_then_primary_then_first() {
        let statements = vec!["en".to_owned(), "it".to_owned()];
        let primary = vec!["it".to_owned()];

        assert_eq!(
            select_statement_lang(&statements, &primary, "en"),
            Some("en")
        );
        assert_eq!(
            select_statement_lang(&statements, &primary, "es"),
            Some("it")
        );
        assert_eq!(select_statement_lang(&statements, &[], "es"), Some("en"));
        assert_eq!(select_statement_lang(&[], &primary, "en"), None);
    }

    #[wasm_bindgen_test]
    fn statement_url_formats_with_and_without_lang_code() {
        assert_eq!(
            build_statement_url("/cms", "batch", "en"),
            "/cms/tasks/batch/statements/en/batch.en.pdf"
        );
        assert_eq!(
            build_statement_url("/cms/", "batch", ""),
            "/cms/tasks/batch/statements/"
        );
    }
}
