use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};

use super::error::{AppError, Result};

/// 哈希密码
///
/// # Errors
///
/// Argon2 哈希失败时返回密码错误。
pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();

    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| AppError::PasswordError(e.to_string()))
}

/// 验证密码
///
/// # Errors
///
/// 存储的密码哈希无法解析时返回密码错误。密码不匹配时返回 `Ok(false)`。
pub fn verify_password(password: &str, password_hash: &str) -> Result<bool> {
    let parsed_hash =
        PasswordHash::new(password_hash).map_err(|e| AppError::PasswordError(e.to_string()))?;

    let argon2 = Argon2::default();

    Ok(argon2
        .verify_password(password.as_bytes(), &parsed_hash)
        .is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_password_hashing_and_verification() {
        let password = "test_password_123";
        let hashed = hash_password(password).expect("password hashing should succeed");

        assert!(verify_password(password, &hashed).expect("correct password check should succeed"));
        assert!(!verify_password("wrong_password", &hashed)
            .expect("wrong password check should succeed"));
    }
}
