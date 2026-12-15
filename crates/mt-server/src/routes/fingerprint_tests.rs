//! 从 `fingerprint.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use mt_sources::http::HttpError;
use mt_sources::{Discogs, DiscogsQuery, HttpGet};

struct Canned {
    body: String,
}

impl HttpGet for Canned {
    fn get(&self, _url: &str, _headers: &[(&str, &str)]) -> Result<String, HttpError> {
        Ok(self.body.clone())
    }
}

/// 401 = token 被撤销；确定性错误不重试，探测应立即观察到失败。
struct Unauthorized;

impl HttpGet for Unauthorized {
    fn get(&self, _url: &str, _headers: &[(&str, &str)]) -> Result<String, HttpError> {
        Err(HttpError::Status(401))
    }
}

/// 回归 R16-F84-2 / issue #169：共享缓存里已有成功结果，也不能让「测试连接」误报成功。
#[test]
fn discogs_probe_does_not_short_circuit_on_seeded_shared_cache() {
    let token = "nocache-probe-revoked-token";
    let title = "NocacheProbeUniqueTitle";
    // 必须与 discogs_probe 的 base 一致：缓存键是 token 指纹 + 完整 URL。
    let base = "https://api.discogs.com";

    // 前置：用普通（带共享缓存）客户端把一次成功结果写进进程级缓存。
    let seeder = Discogs::with_client(
        Box::new(Canned {
            body: r#"{"results":[{"id":1,"title":"A - NocacheProbeUniqueTitle"}]}"#.into(),
        }),
        base.to_string(),
        "ua".into(),
        Some(token.into()),
    );
    let seeded = seeder
        .search_release(&DiscogsQuery {
            title: title.into(),
            artist: None,
        })
        .expect("前置条件：成功响应应写入共享缓存");
    assert_eq!(seeded.len(), 1, "前置条件：共享缓存里应有成功结果");

    // 对照：同 token + 同查询下，带缓存的客户端确实能读到刚才那条成功结果，
    // 证明缓存条目在探测使用的键上可达——否则下面的断言可能因键漂移而空过。
    let cached = Discogs::with_client(
        Box::new(Unauthorized),
        base.to_string(),
        "ua".into(),
        Some(token.into()),
    );
    let control = cached
        .search_release(&DiscogsQuery {
            title: title.into(),
            artist: None,
        })
        .expect("对照：同键的带缓存客户端应读到共享缓存的成功结果");
    assert_eq!(control.len(), 1, "对照：共享缓存条目必须在探测键上可达");

    // 连接测试：同一 token + 同一查询，但此刻 Discogs 返回 401（token 已撤销）。
    let probed = discogs_probe(Box::new(Unauthorized), token.into(), title.into(), None);
    assert!(
        probed.is_err(),
        "共享缓存的成功结果不得短路连接测试，应观察到当前失败：{probed:?}"
    );
}
