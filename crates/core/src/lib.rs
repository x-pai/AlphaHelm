//! AlphaHelm 共用库：C 端协议、通达信字段解析、定点金额。
//! 这里的代码只做确定性解析，不做任何 IO，便于单元测试。

pub mod calendar;
pub mod compile;
pub mod compliance;
pub mod money;
pub mod perf;
pub mod valuation;
pub mod protocol;
pub mod risk;
pub mod tdx;
