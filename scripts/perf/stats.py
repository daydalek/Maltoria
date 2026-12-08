"""Stdlib-only statistical analysis routines for Maltoria perf evaluation.

Includes:
- Summary statistics (median, mean, sample stddev with n-1, linear-interpolated percentiles)
- Seeded bootstrap confidence intervals on the ratio of medians
- Seeded two-sided permutation test on difference of medians
- Tie-corrected Mann-Whitney U test (normal approximation with continuity correction)
- Cliff's delta non-parametric effect size and magnitude classification
- Empirical log-log scaling exponent estimation (pairwise + OLS slope)
"""

from __future__ import annotations

import math
import random
from typing import Sequence


def percentile(sorted_values: Sequence[float], p: float) -> float:
    """Linear-interpolated percentile at `idx = p * (n - 1)` on a pre-sorted sequence."""
    n = len(sorted_values)
    if n == 0:
        return 0.0
    if n == 1:
        return float(sorted_values[0])
    p_clamped = max(0.0, min(1.0, float(p)))
    idx = p_clamped * (n - 1)
    lo = int(math.floor(idx))
    hi = int(math.ceil(idx))
    if lo == hi:
        return float(sorted_values[lo])
    frac = idx - lo
    return float(sorted_values[lo]) * (1.0 - frac) + float(sorted_values[hi]) * frac


def median(values: Sequence[float]) -> float:
    """Compute the median of a sequence of numbers (0.0 if empty)."""
    if not values:
        return 0.0
    return percentile(sorted(values), 0.5)


def mean(values: Sequence[float]) -> float:
    if not values:
        return 0.0
    return sum(values) / len(values)


def sample_stddev(values: Sequence[float]) -> float:
    """Sample standard deviation using Bessel's correction (n - 1), 0.0 if n <= 1."""
    n = len(values)
    if n <= 1:
        return 0.0
    m = sum(values) / n
    var = sum((x - m) ** 2 for x in values) / (n - 1)
    return math.sqrt(max(0.0, var))


def summary_stats(samples: Sequence[float]) -> dict[str, float]:
    """Compute exact contract summary fields from raw samples."""
    if not samples:
        return {
            "median": 0.0,
            "mean": 0.0,
            "stddev": 0.0,
            "p95": 0.0,
            "p99": 0.0,
            "min": 0.0,
            "max": 0.0,
        }
    ordered = sorted(float(x) for x in samples)
    return {
        "median": percentile(ordered, 0.5),
        "mean": mean(ordered),
        "stddev": sample_stddev(ordered),
        "p95": percentile(ordered, 0.95),
        "p99": percentile(ordered, 0.99),
        "min": ordered[0],
        "max": ordered[-1],
    }


def bootstrap_median_ratio_ci(
    baseline_samples: Sequence[float],
    variant_samples: Sequence[float],
    *,
    n_boot: int = 2000,
    alpha: float = 0.05,
    seed: int = 42,
) -> dict[str, float | None]:
    """Seeded non-parametric percentile bootstrap CI on `median(variant) / median(baseline)`.

    Also returns the inverted speedup CI (`median(baseline) / median(variant)`).
    When the baseline median is 0, ratio fields degrade cleanly to `None`.
    """
    base = [float(x) for x in baseline_samples]
    var = [float(x) for x in variant_samples]
    if not base or not var:
        return {
            "ratio": None,
            "ci_low": None,
            "ci_high": None,
            "speedup_ci_low": None,
            "speedup_ci_high": None,
        }

    base_med = median(base)
    var_med = median(var)
    point_ratio = (var_med / base_med) if base_med != 0.0 else None

    if len(base) == 1 and len(var) == 1:
        inv = (base_med / var_med) if var_med != 0.0 else None
        return {
            "ratio": point_ratio,
            "ci_low": point_ratio,
            "ci_high": point_ratio,
            "speedup_ci_low": inv,
            "speedup_ci_high": inv,
        }

    rng = random.Random(seed)
    n_b = len(base)
    n_v = len(var)
    ratios: list[float] = []
    speedups: list[float] = []

    for _ in range(max(1, n_boot)):
        b_draw = [base[rng.randrange(n_b)] for _ in range(n_b)]
        v_draw = [var[rng.randrange(n_v)] for _ in range(n_v)]
        bm = median(b_draw)
        vm = median(v_draw)
        if bm != 0.0:
            ratios.append(vm / bm)
        if vm != 0.0:
            speedups.append(bm / vm)

    half_alpha = alpha / 2.0
    if ratios:
        ratios.sort()
        ci_low: float | None = percentile(ratios, half_alpha)
        ci_high: float | None = percentile(ratios, 1.0 - half_alpha)
    else:
        ci_low = None
        ci_high = None

    if speedups:
        speedups.sort()
        sp_low: float | None = percentile(speedups, half_alpha)
        sp_high: float | None = percentile(speedups, 1.0 - half_alpha)
    else:
        sp_low = None
        sp_high = None

    return {
        "ratio": point_ratio,
        "ci_low": ci_low,
        "ci_high": ci_high,
        "speedup_ci_low": sp_low,
        "speedup_ci_high": sp_high,
    }


def _midranks(values: Sequence[float]) -> list[float]:
    """Compute 1-based midranks for a sequence, preserving input order."""
    n = len(values)
    indexed = sorted(enumerate(values), key=lambda item: item[1])
    ranks = [0.0] * n
    i = 0
    while i < n:
        j = i + 1
        while j < n and indexed[j][1] == indexed[i][1]:
            j += 1
        midrank = (i + 1 + j) / 2.0
        for k in range(i, j):
            ranks[indexed[k][0]] = midrank
        i = j
    return ranks


def permutation_test_rank_sum(
    baseline_samples: Sequence[float],
    variant_samples: Sequence[float],
    *,
    n_perm: int = 2000,
    seed: int = 42,
) -> float:
    """Seeded two-sided permutation test on the Mann-Whitney / Wilcoxon rank sum.

    Non-parametric, outlier-robust, and immune to the step-function degeneracy of
    raw median permutations on constant/deterministic distributions (e.g. `[0]*5` vs `[12]*5`).
    Uses the Phipson-Smyth `(exceed + 1) / (n_perm + 1)` estimator.
    """
    base = [float(x) for x in baseline_samples]
    var = [float(x) for x in variant_samples]
    n_b = len(base)
    n_v = len(var)
    if n_b == 0 or n_v == 0:
        return 1.0

    ranks = _midranks(base + var)
    expected = n_b * (n_b + n_v + 1) / 2.0
    observed = abs(sum(ranks[:n_b]) - expected)
    if observed <= 1e-12:
        return 1.0

    rng = random.Random(seed)
    exceed = 0
    eps = 1e-12 * max(1.0, observed)
    perm_ranks = list(ranks)
    for _ in range(max(1, n_perm)):
        rng.shuffle(perm_ranks)
        diff = abs(sum(perm_ranks[:n_b]) - expected)
        if diff >= observed - eps:
            exceed += 1
    return (exceed + 1) / (max(1, n_perm) + 1)


def permutation_test_median(
    baseline_samples: Sequence[float],
    variant_samples: Sequence[float],
    *,
    n_perm: int = 2000,
    seed: int = 42,
) -> float:
    """Seeded two-sided permutation test p-value for difference in medians.

    Uses the Phipson-Smyth `(exceed + 1) / (n_perm + 1)` estimator so p-values stay
    strictly positive and properly calibrated under Monte Carlo sampling.
    """
    base = [float(x) for x in baseline_samples]
    var = [float(x) for x in variant_samples]
    n_b = len(base)
    n_v = len(var)
    if n_b == 0 or n_v == 0:
        return 1.0

    observed = abs(median(var) - median(base))
    if observed == 0.0:
        return 1.0

    combined = base + var
    rng = random.Random(seed)
    exceed = 0
    eps = 1e-12 * max(1.0, observed)
    for _ in range(max(1, n_perm)):
        rng.shuffle(combined)
        perm_diff = abs(median(combined[n_b:]) - median(combined[:n_b]))
        if perm_diff >= observed - eps:
            exceed += 1
    return (exceed + 1) / (max(1, n_perm) + 1)


def mann_whitney_u(
    baseline_samples: Sequence[float],
    variant_samples: Sequence[float],
) -> dict[str, float]:
    """Two-sided Mann-Whitney U test with midrank tie handling and normal approximation.

    Returns `{"u": float, "z": float, "p_value": float}`.
    """
    base = [float(x) for x in baseline_samples]
    var = [float(x) for x in variant_samples]
    n1 = len(base)
    n2 = len(var)
    if n1 == 0 or n2 == 0:
        return {"u": 0.0, "z": 0.0, "p_value": 1.0}

    tagged = [(val, 0) for val in base] + [(val, 1) for val in var]
    tagged.sort(key=lambda item: item[0])

    n_total = n1 + n2
    rank_sum_1 = 0.0
    tie_correction_sum = 0.0

    i = 0
    while i < n_total:
        j = i + 1
        while j < n_total and tagged[j][0] == tagged[i][0]:
            j += 1
        count = j - i
        # 1-based midrank for indices [i, j)
        midrank = (i + 1 + j) / 2.0
        for k in range(i, j):
            if tagged[k][1] == 0:
                rank_sum_1 += midrank
        if count > 1:
            tie_correction_sum += count * (count * count - 1)
        i = j

    u1 = rank_sum_1 - n1 * (n1 + 1) / 2.0
    u2 = n1 * n2 - u1
    u_stat = min(u1, u2)

    mu = n1 * n2 / 2.0
    if n_total <= 1:
        return {"u": u_stat, "z": 0.0, "p_value": 1.0}
    tie_term = tie_correction_sum / (n_total * (n_total - 1))
    variance = (n1 * n2 / 12.0) * ((n_total + 1) - tie_term)
    if variance <= 0.0:
        return {"u": u_stat, "z": 0.0, "p_value": 1.0}

    sigma = math.sqrt(variance)
    # Continuity correction of 0.5 toward mu.
    diff = abs(u1 - mu)
    z = max(0.0, diff - 0.5) / sigma
    p_value = math.erfc(z / math.sqrt(2.0))
    return {"u": u_stat, "z": z, "p_value": min(1.0, max(0.0, p_value))}


def cliffs_delta(
    baseline_samples: Sequence[float],
    variant_samples: Sequence[float],
) -> dict[str, float | str]:
    """Compute Cliff's delta `P(variant > baseline) - P(variant < baseline)` in [-1, 1].

    Positive delta means variant values tend to be larger than baseline values;
    negative delta means variant values tend to be smaller than baseline values.
    Thresholds follow Romano et al. (2006): 0.147 / 0.33 / 0.474.
    """
    base = [float(x) for x in baseline_samples]
    var = [float(x) for x in variant_samples]
    if not base or not var:
        return {"delta": 0.0, "magnitude": "negligible"}

    greater = 0
    less = 0
    for v in var:
        for b in base:
            if v > b:
                greater += 1
            elif v < b:
                less += 1
    delta = (greater - less) / (len(base) * len(var))
    abs_d = abs(delta)
    if abs_d < 0.147:
        mag = "negligible"
    elif abs_d < 0.33:
        mag = "small"
    elif abs_d < 0.474:
        mag = "medium"
    else:
        mag = "large"
    return {"delta": delta, "magnitude": mag}


def empirical_scaling_exponent(
    points: Sequence[tuple[float, float]],
    *,
    superlinear_threshold: float = 1.25,
) -> dict[str, object]:
    """Estimate scaling exponent `k` for `t ~ n^k` from `(n, metric)` pairs.

    Computes both consecutive pairwise exponents `log(t2/t1) / log(n2/n1)` and an
    overall OLS log-log slope across all positive points (`n > 0`, `t > 0`).
    """
    valid = sorted(
        [(float(n), float(t)) for n, t in points if n > 0 and t > 0],
        key=lambda pair: pair[0],
    )
    pairwise: list[dict[str, float]] = []
    for (n1, t1), (n2, t2) in zip(valid, valid[1:]):
        if n2 <= n1:
            continue
        exp = math.log(t2 / t1) / math.log(n2 / n1)
        pairwise.append({"n1": n1, "n2": n2, "t1": t1, "t2": t2, "exponent": exp})

    ols_slope: float | None = None
    if len(valid) >= 2:
        xs = [math.log(n) for n, _ in valid]
        ys = [math.log(t) for _, t in valid]
        mx = sum(xs) / len(xs)
        my = sum(ys) / len(ys)
        denom = sum((x - mx) ** 2 for x in xs)
        if denom > 0.0:
            ols_slope = sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / denom

    max_pairwise = max((p["exponent"] for p in pairwise), default=None)
    # Flag super-linear if the overall slope exceeds threshold OR the largest-N segment does.
    tail_exp = pairwise[-1]["exponent"] if pairwise else None
    is_superlinear = bool(
        (ols_slope is not None and ols_slope > superlinear_threshold)
        or (tail_exp is not None and tail_exp > superlinear_threshold)
    )
    return {
        "ols_exponent": ols_slope,
        "tail_exponent": tail_exp,
        "max_pairwise_exponent": max_pairwise,
        "pairwise": pairwise,
        "superlinear": is_superlinear,
        "threshold": superlinear_threshold,
    }
