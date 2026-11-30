//! 本地账号登录：argon2 存密码哈希；会话令牌只存 SHA-256 哈希。

use crate::state::AppState;
use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::FromRequestParts;
use axum::http::{request::Parts, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rand::RngCore;
use serde::Serialize;
use sha2::{Digest, Sha256};

pub const COOKIE: &str = "ah_session";
pub const ROLES: &[&str] = &["经理", "风控", "交易员", "运营", "只读"];

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        if let sqlx::Error::Database(d) = &e {
            if d.is_unique_violation() {
                return ApiError(StatusCode::CONFLICT, "已存在相同的记录".into());
            }
        }
        tracing::error!("数据库错误：{e}");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "数据库错误".into())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!("{e:#}");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

pub fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("密码哈希失败：{e}"))
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash).map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok()).unwrap_or(false)
}

/// 随机令牌（64 位十六进制）
pub fn new_token() -> String {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

pub fn sha256(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role: String,
}

impl User {
    pub fn require(&self, roles: &[&str]) -> Result<(), ApiError> {
        if roles.contains(&self.role.as_str()) {
            Ok(())
        } else {
            Err(ApiError(StatusCode::FORBIDDEN, format!("需要以下角色之一：{}", roles.join("、"))))
        }
    }
}

fn token_from(parts: &Parts) -> Option<String> {
    if let Some(v) = parts.headers.get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(t) = v.strip_prefix("Bearer ") {
            return Some(t.trim().to_string());
        }
    }
    let cookies = parts.headers.get("cookie")?.to_str().ok()?;
    cookies.split(';').find_map(|c| c.trim().strip_prefix(&format!("{COOKIE}=")).map(|s| s.to_string()))
}

impl FromRequestParts<AppState> for User {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let unauth = || ApiError(StatusCode::UNAUTHORIZED, "请先登录".into());
        let token = token_from(parts).ok_or_else(unauth)?;
        sqlx::query_as::<_, User>(
            "SELECT u.id, u.username, u.display_name, u.role FROM session s JOIN app_user u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND s.expires_at > now() AND u.active",
        )
        .bind(sha256(&token))
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(unauth)
    }
}

pub async fn seed_admin(st: &AppState) -> anyhow::Result<()> {
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM app_user").fetch_one(&st.db).await?;
    if n > 0 {
        return Ok(());
    }
    let Some(pw) = &st.cfg.admin_password else {
        tracing::warn!("还没有任何用户：设置 ALPHAHELM_ADMIN_PASSWORD 后重启，会创建管理员 admin（经理角色）");
        return Ok(());
    };
    sqlx::query("INSERT INTO app_user(username, display_name, role, password_hash) VALUES ('admin','管理员','经理',$1)")
        .bind(hash_password(pw)?)
        .execute(&st.db)
        .await?;
    tracing::info!("已创建管理员 admin（经理角色）");
    Ok(())
}

pub async fn audit(st: &AppState, user: Option<i64>, object: &str, action: &str, before: Option<serde_json::Value>, after: Option<serde_json::Value>) {
    let r = sqlx::query("INSERT INTO audit_log(user_id, object, action, before, after) VALUES ($1,$2,$3,$4,$5)")
        .bind(user)
        .bind(object)
        .bind(action)
        .bind(before)
        .bind(after)
        .execute(&st.db)
        .await;
    if let Err(e) = r {
        tracing::error!("写审计日志失败：{e}");
    }
}
