//! 客户品牌：管理人名称、登记编号、logo、联系方式、页脚声明、报告主色。月报抬头和页脚使用。

use crate::auth::{audit, bad, ApiError, User};
use crate::state::AppState;
use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

type R<T> = Result<T, ApiError>;

/// logo 上限（data URI 长度）
const LOGO_MAX: usize = 400 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize, sqlx::FromRow)]
pub struct Brand {
    pub company: String,
    pub short_name: String,
    pub reg_no: String,
    pub contact: String,
    pub footer: String,
    pub accent: String,
    pub logo: String,
}

pub async fn load(st: &AppState) -> anyhow::Result<Brand> {
    let b: Option<Brand> = sqlx::query_as("SELECT company, short_name, reg_no, contact, footer, accent, logo FROM brand WHERE id = 1").fetch_optional(&st.db).await?;
    Ok(b.unwrap_or_default())
}

pub async fn get(State(st): State<AppState>, _u: User) -> R<Json<Brand>> {
    Ok(Json(load(&st).await?))
}

fn valid_logo(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    let ok_head = ["data:image/png;base64,", "data:image/jpeg;base64,", "data:image/svg+xml;base64,", "data:image/webp;base64,"].iter().any(|h| s.starts_with(h));
    let body = s.split_once(',').map(|x| x.1).unwrap_or("");
    ok_head && !body.is_empty() && body.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
}

fn valid_accent(s: &str) -> bool {
    s.is_empty() || (s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit()))
}

pub async fn put(State(st): State<AppState>, u: User, Json(mut b): Json<Brand>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    for (name, s, max) in [("管理人全称", &mut b.company, 80), ("简称", &mut b.short_name, 30), ("登记编号", &mut b.reg_no, 40), ("联系方式", &mut b.contact, 300), ("页脚声明", &mut b.footer, 1000)] {
        *s = s.trim().to_string();
        if s.chars().count() > max {
            return Err(bad(format!("{name}最多 {max} 个字")));
        }
    }
    b.accent = b.accent.trim().to_lowercase();
    if !valid_accent(&b.accent) {
        return Err(bad("主色请用 #RRGGBB 格式"));
    }
    if b.logo.len() > LOGO_MAX {
        return Err(bad("logo 文件太大（上限约 300 KB），请压缩后再上传"));
    }
    if !valid_logo(&b.logo) {
        return Err(bad("logo 只支持 PNG、JPG、SVG、WebP 图片"));
    }
    let before = load(&st).await?;
    sqlx::query("UPDATE brand SET company=$1, short_name=$2, reg_no=$3, contact=$4, footer=$5, accent=$6, logo=$7, updated_at=now(), updated_by=$8 WHERE id = 1")
        .bind(&b.company)
        .bind(&b.short_name)
        .bind(&b.reg_no)
        .bind(&b.contact)
        .bind(&b.footer)
        .bind(&b.accent)
        .bind(&b.logo)
        .bind(u.id)
        .execute(&st.db)
        .await?;
    let brief = |x: &Brand| json!({"company": x.company, "short_name": x.short_name, "reg_no": x.reg_no, "contact": x.contact, "footer": x.footer, "accent": x.accent, "logo_bytes": x.logo.len()});
    audit(&st, Some(u.id), "brand", "修改", Some(brief(&before)), Some(brief(&b))).await;
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation() {
        assert!(valid_logo(""));
        assert!(valid_logo("data:image/png;base64,iVBORw0KGgo="));
        assert!(!valid_logo("data:text/html;base64,PGh0bWw+"));
        assert!(!valid_logo("data:image/png;base64,\"><script>"));
        assert!(valid_accent("#2453a6") && valid_accent(""));
        assert!(!valid_accent("red") && !valid_accent("#12345g"));
    }
}
