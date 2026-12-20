//! 协议与 UI Schema 版本号协商及语义版本范围校验。

use crate::error::RpcError;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;
use std::str::FromStr;

/// 协议版本号（`<major>.<minor>`），独立于产品版本演进。
///
/// 握手时仅允许主版本相同的双方通信，并协商为较小的次版本。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtocolVersion {
    /// 主版本号；不兼容变更递增。
    pub major: u16,
    /// 次版本号；向后兼容的能力新增递增。
    pub minor: u16,
}

impl ProtocolVersion {
    /// 构造一个协议版本号。
    pub const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }

    /// 协商宿主与插件的共同协议版本。
    ///
    /// 主版本一致时返回双方均支持的最高次版本（即 `min(host.minor, plugin.minor)`）；
    /// 主版本不同返回 `None`。
    pub const fn negotiate(host: Self, plugin: Self) -> Option<Self> {
        if host.major != plugin.major {
            return None;
        }
        let minor = if host.minor < plugin.minor {
            host.minor
        } else {
            plugin.minor
        };
        Some(Self {
            major: host.major,
            minor,
        })
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl FromStr for ProtocolVersion {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let Some((major_str, minor_str)) = s.split_once('.') else {
            return Err("协议版本必须为 <major>.<minor> 格式".to_owned());
        };
        // 拒绝额外的点分段、空白或符号前缀，防止 `"1.0.0"` 或 `"+1.0"` 被误接受。
        if minor_str.contains('.')
            || major_str.is_empty()
            || minor_str.is_empty()
            || !major_str.bytes().all(|b| b.is_ascii_digit())
            || !minor_str.bytes().all(|b| b.is_ascii_digit())
        {
            return Err("协议版本必须仅包含非负整数主次版本号".to_owned());
        }
        let major = major_str
            .parse::<u16>()
            .map_err(|_| "主版本号超出 u16 范围".to_owned())?;
        let minor = minor_str
            .parse::<u16>()
            .map_err(|_| "次版本号超出 u16 范围".to_owned())?;
        Ok(Self { major, minor })
    }
}

impl Serialize for ProtocolVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ProtocolVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_str(&raw).map_err(de::Error::custom)
    }
}

/// 校验服务依赖的 semver 版本范围表达式。
///
/// 失败时返回 `-32602 Invalid params`，`data.field` 指向 `"requires"`。
pub fn validate_version_req(req: &str) -> Result<semver::VersionReq, RpcError> {
    let trimmed = req.trim();
    if trimmed.is_empty() {
        return Err(RpcError::invalid_params(
            "服务版本范围不能为空",
            Some("requires".to_owned()),
        ));
    }
    semver::VersionReq::parse(trimmed).map_err(|_| {
        RpcError::invalid_params("无效的 semver 版本范围", Some("requires".to_owned()))
    })
}

/// 判断给定服务版本是否满足 semver 范围要求。
///
/// `version` 或 `req` 格式非法时返回 `-32602 Invalid params`。
pub fn matches_version_req(version: &str, req: &str) -> Result<bool, RpcError> {
    let parsed_version = semver::Version::parse(version.trim()).map_err(|_| {
        RpcError::invalid_params("无效的 semver 版本号", Some("version".to_owned()))
    })?;
    let parsed_req = validate_version_req(req)?;
    Ok(parsed_req.matches(&parsed_version))
}
