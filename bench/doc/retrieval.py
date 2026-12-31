"""Offline retrieval and aggregate metrics for the documentation benchmark."""

from statistics import fmean


def _results(response):
    if not isinstance(response, tuple) or len(response) != 2:
        raise ValueError("expected (results, stdout byte length)")
    records, size = response
    if type(size) is not int or size <= 0 or not isinstance(records, list):
        raise ValueError("invalid results list or stdout byte length")
    for record in records:
        if (not isinstance(record, dict)
                or not isinstance(record.get("path"), str)
                or not record["path"].strip()):
            raise ValueError("expected a document with a nonempty path")
    return records, size


def retrieve(query, task):
    """Rank the first exact path match and measure the target even on a miss."""
    expected = task["expected"]
    results, _ = _results(query("search", task["query"], "--limit", "5"))
    if len(results) > 5:
        raise ValueError("search exceeded the five-result limit")

    context, size = _results(
        query("context", expected, "--level", "usage", "--budget", "4096")
    )
    if not context or context[0]["path"] != expected:
        raise ValueError(f"expected first context record for {expected}")

    for rank, hit in enumerate(results, 1):
        if hit["path"] == expected:
            return rank, hit, context[0], size
    return None, None, context[0], size


def summarize(rows):
    """Compute metrics over all tasks, counting misses as zero reciprocal rank."""
    if not isinstance(rows, list) or not rows:
        raise ValueError("expected a nonempty list of benchmark rows")
    for row in rows:
        if not isinstance(row, dict) or "rank" not in row:
            raise ValueError("expected a benchmark row with a rank")
        rank = row["rank"]
        if rank is not None and (type(rank) is not int or not 1 <= rank <= 5):
            raise ValueError("rank must be None or an integer from 1 to 5")
        if type(row.get("context_bytes")) is not int or row["context_bytes"] <= 0:
            raise ValueError("expected a positive context byte count")
        if not isinstance(row.get("agreement"), bool):
            raise ValueError("expected boolean agreement")

    ranks = [row["rank"] for row in rows]
    return {
        "top1_accuracy": fmean(rank == 1 for rank in ranks),
        "top5_accuracy": fmean(rank is not None for rank in ranks),
        "mrr": fmean(1 / rank if rank else 0 for rank in ranks),
        "mean_context_bytes": fmean(row["context_bytes"] for row in rows),
        "agreement_rate": fmean(row["agreement"] for row in rows),
    }
