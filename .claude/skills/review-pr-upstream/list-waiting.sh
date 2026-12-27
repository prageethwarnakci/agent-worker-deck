#!/usr/bin/env bash
#
# Read-only discovery for /review-pr-upstream: every open PR in a repo that is
# genuinely waiting on the authenticated user's review. Creates nothing,
# checks out nothing, posts nothing.
#
# Usage: list-waiting.sh [owner/name]
#   With no argument, the upstream repository, vfarcic/dot-agent-deck. No git
#   remote is read, so a credential in a remote URL can never be printed.
#
# "Waiting on me" = open, not authored by me, and either:
#   - I'm currently a requested reviewer, or
#   - my last review is DISMISSED (dismiss_stale_reviews_on_push does that to
#     an approval), or it is CHANGES_REQUESTED / COMMENTED / APPROVED on a
#     commit that is no longer the head. GitHub's UI re-flags neither as a
#     fresh request.
#
# Output: KEY=value prelude, then one compact JSON object per in-scope PR
# (JSON Lines), then WAITING_COUNT=<n> and SUCCESS=true. TRUNCATED=true plus a
# MESSAGE= means a search hit its limit. On any failed read, ERROR=true plus a
# MESSAGE=, no WAITING_COUNT and no SUCCESS, exit 0 — never a bare non-zero a
# caller has to interpret.

set -uo pipefail

LIMIT=100

fail() {
  echo "ERROR=true"
  echo "MESSAGE=$1"
  exit 0
}

repo_arg="${1:-vfarcic/dot-agent-deck}"
# The value is not echoed back: a URL passed by mistake can carry a token.
[[ "$repo_arg" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] ||
  fail "The argument is not owner/name. Usage: list-waiting.sh [owner/name]"

command -v gh >/dev/null 2>&1 || fail "GitHub CLI (gh) is required: https://cli.github.com/"
command -v jq >/dev/null 2>&1 || fail "jq is required"

me="$(gh api user --jq .login)" && [ -n "$me" ] ||
  fail "Could not resolve the authenticated gh user (check: gh auth status)"

owner="${repo_arg%%/*}"
name="${repo_arg##*/}"

echo "REPO=${repo_arg}"
echo "ME=${me}"

# --- Candidate PR numbers ---------------------------------------------------
#
# review-requested:  I'm currently in the requested-reviewers list.
# reviewed-by:        I've left a review before, possibly now stale — GitHub
#                     has no search qualifier for "stale", so every PR I've
#                     ever reviewed is a candidate and gets classified below.
truncated=""
all_nums=""
for qualifier in review-requested reviewed-by; do
  nums="$(gh pr list --repo "$repo_arg" --state open --limit "$LIMIT" \
    --search "${qualifier}:${me}" --json number --jq '.[].number')" ||
    fail "The ${qualifier} search on ${repo_arg} failed"
  [ "$(printf '%s\n' "$nums" | grep -c '^[0-9]')" -ge "$LIMIT" ] && truncated="${truncated} ${qualifier}"
  all_nums="$(printf '%s\n%s\n' "$all_nums" "$nums")"
done
if [ -n "$truncated" ]; then
  echo "TRUNCATED=true"
  echo "MESSAGE=Search hit its limit of ${LIMIT}, so the queue is incomplete:${truncated}"
fi

all_nums="$(printf '%s\n' "$all_nums" | grep -E '^[0-9]+$' | sort -n -u || true)"

# --- Per-PR classification --------------------------------------------------
#
# gh pr view --json reviewRequests entries carry `login` for a User reviewer
# or `name` for a Team; match on (.login // .name). gh api's own --jq cannot
# take --arg, so $me is threaded through a separate `jq --arg` pass instead of
# being inlined into a --jq expression anywhere in this script.
classify_filter='
  (.author.login == $me) as $isMine |
  (.reviewRequests // [] | map(.login // .name) | index($me) != null) as $requested |
  ((.reviews // [])
    | map(select(.author.login == $me and .state != "PENDING"))
    | sort_by(.submittedAt) | last) as $lastReview |
  .headRefOid as $head |
  {
    number, title, url, isDraft,
    author: .author.login,
    headRefOid: $head,
    myLastReviewState: ($lastReview.state // null),
    myLastReviewAt: ($lastReview.submittedAt // null),
    myLastReviewCommit: ($lastReview.commit.oid // null)
  } + (
    if $isMine then
      {reason: null}
    elif $requested then
      {reason: "review-requested"}
    elif ($lastReview != null
          and ($lastReview.state == "DISMISSED"
               or (($lastReview.state == "CHANGES_REQUESTED" or $lastReview.state == "COMMENTED" or $lastReview.state == "APPROVED")
                   and $lastReview.commit.oid != $head))) then
      {reason: ("stale-review:" + $lastReview.state)}
    else
      {reason: null}
    end
  )
'

# Not expressible in `gh pr view --json`. owner/name/cursor are strings, so -f:
# -F would turn `123` or `true` into another type and read a file for `@...`.
threads_query='
  query($owner:String!, $repo:String!, $pr:Int!, $cursor:String) {
    repository(owner:$owner, name:$repo) {
      pullRequest(number:$pr) {
        reviewThreads(first:100, after:$cursor) {
          pageInfo { hasNextPage endCursor }
          nodes { isResolved }
        }
      }
    }
  }'

waiting=0
for n in $all_nums; do
  info="$(gh pr view "$n" --repo "$repo_arg" \
    --json number,title,url,isDraft,author,reviewRequests,reviews,headRefOid)" ||
    fail "Could not read PR #${n} on ${repo_arg}"

  classified="$(printf '%s' "$info" | jq -ce --arg me "$me" "$classify_filter")" ||
    fail "Could not classify PR #${n} on ${repo_arg}"

  reason="$(printf '%s' "$classified" | jq -r '.reason // "null"')"
  [ "$reason" = "null" ] && continue

  # Unresolved-thread count, paged past 100 threads: unpaged, a zero is
  # unproven, not confirmed.
  unresolved=0
  cursor_args=()
  while :; do
    page="$(gh api graphql -f query="$threads_query" -f owner="$owner" -f repo="$name" -F pr="$n" ${cursor_args[@]+"${cursor_args[@]}"})" ||
      fail "Could not read the review threads of PR #${n} on ${repo_arg}"
    count="$(printf '%s' "$page" | jq -e '[.data.repository.pullRequest.reviewThreads.nodes[] | select(.isResolved | not)] | length')" ||
      fail "Unexpected review-thread data for PR #${n} on ${repo_arg}"
    unresolved=$((unresolved + count))
    cursor="$(printf '%s' "$page" | jq -r '.data.repository.pullRequest.reviewThreads.pageInfo | if .hasNextPage then .endCursor else "" end')" ||
      fail "Unexpected review-thread data for PR #${n} on ${repo_arg}"
    [ -z "$cursor" ] && break
    cursor_args=(-f "cursor=${cursor}")
  done

  waiting=$((waiting + 1))
  printf '%s' "$classified" | jq -c --argjson unresolved "$unresolved" '. + {unresolvedThreads: $unresolved}'
done

echo "WAITING_COUNT=${waiting}"
echo "SUCCESS=true"
