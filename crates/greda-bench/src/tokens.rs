//! Token-efficiency methodology (benchmark-corpus.md §3).
//!
//! Upstream's headline compares 5 structural queries (~3.4k tokens) against
//! file-by-file grep (~412k tokens). The referee replicates that, then adds the
//! axis upstream omits: **tool-definition tokens are paid on every request of
//! the session**. Greda ships 6 tools, upstream ships 14 (mcp-surface.md); that
//! fixed per-request tax belongs in an honest whole-session number.

/// Greda's tool count (mcp-surface.md).
pub const GREDA_TOOLS: u32 = 6;

/// Upstream's tool count (mcp-surface.md: "Upstream ships 14 tools").
pub const UPSTREAM_TOOLS: u32 = 14;

/// Rough token estimate: ~4 characters per token, the standard byte-pair
/// heuristic. Exact tokenisation is model-specific; the *methodology* is the
/// deliverable, not a single vendor's count.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// The token cost of one MCP session under a given tool surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionCost {
    /// Tokens spent on tool definitions in the system prompt — paid once per
    /// request.
    pub tool_def_tokens: usize,
    /// Number of requests (agent turns) in the session.
    pub requests: u32,
    /// Tokens of query + response payload summed across the session.
    pub payload_tokens: usize,
}

impl SessionCost {
    /// Whole-session token cost, tool definitions included on **every** request
    /// — the number upstream's comparison conveniently excludes.
    pub fn total(&self) -> usize {
        self.tool_def_tokens * self.requests as usize + self.payload_tokens
    }

    /// The fixed per-session tax from tool definitions alone.
    pub fn tool_tax(&self) -> usize {
        self.tool_def_tokens * self.requests as usize
    }
}

/// Reduction ratio of `candidate` versus `baseline`, as a fraction in `[0, 1]`
/// (e.g. `0.992` for upstream's headline 99.2%).
pub fn reduction_ratio(baseline: usize, candidate: usize) -> f64 {
    if baseline == 0 {
        0.0
    } else {
        1.0 - (candidate as f64 / baseline as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_is_chars_over_four_rounded_up() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
    }

    #[test]
    fn tool_tax_scales_with_requests() {
        let c = SessionCost {
            tool_def_tokens: 500,
            requests: 10,
            payload_tokens: 3_400,
        };
        assert_eq!(c.tool_tax(), 5_000);
        assert_eq!(c.total(), 8_400);
    }

    #[test]
    fn reduction_ratio_matches_upstream_headline() {
        // 3.4k of structural vs 412k of grep ≈ 99.2%.
        let r = reduction_ratio(412_000, 3_400);
        assert!((r - 0.9917).abs() < 0.001, "ratio was {r}");
    }

    #[test]
    fn reduction_ratio_zero_baseline_guarded() {
        assert_eq!(reduction_ratio(0, 10), 0.0);
    }
}
