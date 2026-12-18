use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::models::{
    ApplicationRecord, ApplicationStatus, CapabilityTrace, MatchItem, ResumeRecord, SeedJob,
};

#[derive(Default)]
pub struct StoreData {
    pub jobs: Vec<SeedJob>,
    pub resumes: HashMap<String, ResumeRecord>,
    pub applications: HashMap<String, ApplicationRecord>,
    pub traces: Vec<CapabilityTrace>,
}

#[derive(Clone)]
pub struct Store {
    inner: Arc<RwLock<StoreData>>,
}

impl Store {
    /// 加载种子职位并创建内存存储。
    ///
    /// # Errors
    ///
    /// 种子职位文件无法读取或 JSON 无法解析时返回错误。
    pub async fn new() -> Result<Self> {
        let jobs = load_seed_jobs()?;
        Ok(Self {
            inner: Arc::new(RwLock::new(StoreData {
                jobs,
                resumes: HashMap::new(),
                applications: HashMap::new(),
                traces: Vec::new(),
            })),
        })
    }

    pub async fn add_resume(&self, text: String, actor_sub: Option<String>) -> ResumeRecord {
        let id = format!("resume-{}", Uuid::new_v4());
        let record = ResumeRecord {
            resume_id: id.clone(),
            text,
            created_at: chrono::Utc::now().to_rfc3339(),
            actor_sub,
        };
        let mut g = self.inner.write().await;
        g.resumes.insert(id.clone(), record.clone());
        record
    }

    pub async fn get_resume(&self, resume_id: &str) -> Option<ResumeRecord> {
        self.inner.read().await.resumes.get(resume_id).cloned()
    }

    pub async fn jobs(&self) -> Vec<SeedJob> {
        self.inner.read().await.jobs.clone()
    }

    /// 系统写入。weight 固定 auxiliary，source_port 固定 job_match。
    pub async fn append_job_match_traces(&self, actor_sub: &str, matches: &[MatchItem]) {
        if actor_sub.is_empty() || matches.is_empty() {
            return;
        }
        let observed_at = chrono::Utc::now().to_rfc3339();
        let mut g = self.inner.write().await;
        for item in matches {
            g.traces.push(CapabilityTrace {
                label: item.title.clone(),
                source_port: "job_match".to_string(),
                weight: "auxiliary".to_string(),
                observed_at: observed_at.clone(),
                actor_sub: actor_sub.to_string(),
            });
        }
    }

    pub async fn traces_for(&self, actor_sub: &str) -> Vec<CapabilityTrace> {
        self.inner
            .read()
            .await
            .traces
            .iter()
            .filter(|t| t.actor_sub == actor_sub)
            .cloned()
            .collect()
    }

    /// 为指定简历按职位 ID 创建投递记录。
    ///
    /// # Errors
    ///
    /// 任一 `job_id` 不在种子职位中时返回错误。
    pub async fn create_applications(
        &self,
        resume_id: &str,
        job_ids: &[String],
        actor_sub: Option<String>,
    ) -> Result<Vec<ApplicationRecord>> {
        let mut g = self.inner.write().await;
        let mut out = Vec::new();
        for job_id in job_ids {
            let job = g
                .jobs
                .iter()
                .find(|j| j.id == *job_id)
                .with_context(|| format!("unknown job_id: {}", job_id))?;

            let app_id = format!("app-{}", Uuid::new_v4());
            let record = ApplicationRecord {
                application_id: app_id.clone(),
                resume_id: resume_id.to_string(),
                job_id: job.id.clone(),
                title: job.title.clone(),
                company_name: job.company_name.clone(),
                status: ApplicationStatus::Submitted,
                updated_at: chrono::Utc::now().to_rfc3339(),
                user_decision: None,
                actor_sub: actor_sub.clone(),
            };
            g.applications.insert(app_id, record.clone());
            out.push(record);
        }
        Ok(out)
    }

    pub async fn get_application(&self, application_id: &str) -> Option<ApplicationRecord> {
        self.inner
            .read()
            .await
            .applications
            .get(application_id)
            .cloned()
    }

    pub async fn inbox_for_resume(&self, resume_id: &str) -> Vec<ApplicationRecord> {
        let g = self.inner.read().await;
        let mut items: Vec<_> = g
            .applications
            .values()
            .filter(|a| a.resume_id == resume_id)
            .cloned()
            .collect();
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        items
    }

    /// 更新投递的反馈状态。
    ///
    /// # Errors
    ///
    /// `application_id` 不存在时返回错误。
    pub async fn set_feedback(
        &self,
        application_id: &str,
        status: ApplicationStatus,
    ) -> Result<ApplicationRecord> {
        let mut g = self.inner.write().await;
        let app = g
            .applications
            .get_mut(application_id)
            .with_context(|| format!("unknown application_id: {}", application_id))?;
        app.status = status;
        app.updated_at = chrono::Utc::now().to_rfc3339();
        Ok(app.clone())
    }

    /// 记录用户对投递的决定。
    ///
    /// # Errors
    ///
    /// `application_id` 不存在，或 `action` 不是 `interview` / `skip` 时返回错误。
    pub async fn set_decision(
        &self,
        application_id: &str,
        action: &str,
    ) -> Result<ApplicationRecord> {
        let mut g = self.inner.write().await;
        let app = g
            .applications
            .get_mut(application_id)
            .with_context(|| format!("unknown application_id: {}", application_id))?;
        let (status, decision) = match action {
            "interview" => (ApplicationStatus::Interview, "interview"),
            "skip" => (ApplicationStatus::Skipped, "skip"),
            _ => anyhow::bail!("action must be interview or skip"),
        };
        app.status = status;
        app.user_decision = Some(decision.to_string());
        app.updated_at = chrono::Utc::now().to_rfc3339();
        Ok(app.clone())
    }
}

fn load_seed_jobs() -> Result<Vec<SeedJob>> {
    let path = seed_jobs_path();
    let raw =
        fs::read_to_string(&path).with_context(|| format!("read seed jobs: {}", path.display()))?;
    let jobs: Vec<SeedJob> = serde_json::from_str(&raw)?;
    Ok(jobs)
}

fn seed_jobs_path() -> PathBuf {
    if let Ok(p) = std::env::var("JOBFIRST_SEED_JOBS") {
        return PathBuf::from(p);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/seed_jobs.json")
}
