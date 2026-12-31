"""Offline metrics for validated documentation trials."""


def _rate(count, total):
    return count / total if total else None


def score(trace: dict, tasks: list) -> dict:
    """Score first choices over all trials and repairs over first compile failures."""
    expected = {task["id"]: task["expected"] for task in tasks}
    trials = trace["trials"]
    count = len(trials)
    correct = abstained = context_bytes = 0
    compiled = compile_measured = proven = proof_measured = 0
    failed = retried = recovered = 0

    for trial in trials:
        attempts = trial["attempts"]
        first = attempts[0]
        correct += first["api"] == expected[trial["id"]]
        abstained += first["api"] is None
        compile_measured += first["compiled"] is not None
        compiled += first["compiled"] is True
        proof_measured += first["proven"] is not None
        proven += first["proven"] is True
        context_bytes += sum(attempt["context_bytes"] for attempt in attempts)

        if first["compiled"] is False:
            failed += 1
            retried += len(attempts) > 1
            recovered += any(attempt["compiled"] is True for attempt in attempts[1:])

    wrong = count - correct - abstained
    return {
        "corpus_tasks": len(tasks),
        "trials": count,
        "coverage_rate": _rate(count, len(tasks)),
        "first_api_correct": correct,
        "first_api_accuracy": _rate(correct, count),
        "first_api_wrong": wrong,
        "first_api_wrong_rate": _rate(wrong, count),
        "first_api_abstained": abstained,
        "first_api_abstention_rate": _rate(abstained, count),
        "first_compile_measured": compile_measured,
        "first_compile_passed": compiled,
        "first_compile_rate": _rate(compiled, compile_measured),
        "first_proof_measured": proof_measured,
        "first_proof_passed": proven,
        "first_proof_rate": _rate(proven, proof_measured),
        "context_bytes_total": context_bytes,
        "context_bytes_mean_per_trial": context_bytes / count,
        "first_compile_failed": failed,
        "repair_attempted": retried,
        "repair_attempt_rate": _rate(retried, failed),
        "recovered": recovered,
        "recovery_rate": _rate(recovered, failed),
    }
