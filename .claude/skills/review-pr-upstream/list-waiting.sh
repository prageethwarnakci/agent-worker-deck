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
#   - I'm currently a requested reviewer, by name or through a team of the
#     repository owner's organization that I belong to, or
#   - my last review is DISMISSED (dismiss_stale_reviews_on_push does that to
#     an approval), or it is CHANGES_REQUESTED / COMMENTED / APPROVED on a
#     commit that is no longer the head. GitHub's UI re-flags neither as a
#     fresh request.
#
# Output: KEY=value prelude, then one compact JSON object per in-scope PR
# (JSON Lines), then WAITING_COUNT=<n> and SUCCESS=true. TRUNCATED=true plus a
# MESSAGE= means a search hit its limit. A MESSAGE= on its own, right after
# ME=, is a note about the team searches: either no team of the owner includes
# this account (a person's repository has none), or the account's teams could
# not be read, so team requests were not searched. On any failed read,
# including a repository that does not exist or cannot be seen, ERROR=true plus
# a MESSAGE=, no WAITING_COUNT and no SUCCESS, exit 0 — never a bare non-zero a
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

# A search in a repository that does not exist, or that this account cannot see,
# answers [] and succeeds, so without this read a mistyped name would end as an
# empty queue with SUCCESS=true. Only the owner/name shape checked above is
# echoed back.
gh repo view "$repo_arg" --json nameWithOwner >/dev/null ||
  fail "Could not read the repository ${repo_arg}: it does not exist, this account cannot see it, or GitHub did not answer"

owner="${repo_arg%%/*}"
name="${repo_arg##*/}"

echo "REPO=${repo_arg}"
echo "ME=${me}"

# --- Teams ------------------------------------------------------------------
#
# `review-requested:<me>` does not list a request made to a team I belong to;
# GitHub has a separate qualifier for it, team-review-requested:<org>/<team>.
# So read the teams this account belongs to in the repository owner's
# organization (GET /user/teams) and search each one as well.
#
# Teams that cannot be read are not an error and not a guess: say so in a
# MESSAGE= line and carry on with the person-level searches. gh's own error is
# not shown, because the note below says what to do about it.
team_keys=""
if teams_raw="$(gh api --paginate 'user/teams?per_page=100' 2>/dev/null)" &&
  team_slugs="$(printf '%s' "$teams_raw" | jq -r --arg owner "$owner" '
    .[]
    | select(((.organization.login // "") | ascii_downcase) == ($owner | ascii_downcase))
    | .slug // empty' 2>/dev/null)"; then
  # A slug ends up in a search, so one that is not a plain name is left out.
  while IFS= read -r slug; do
    [[ "$slug" =~ ^[A-Za-z0-9_.-]+$ ]] || continue
    team_keys="${team_keys}${owner}/${slug}"$'\n'
  done <<<"$team_slugs"
  [ -n "$team_keys" ] ||
    echo "MESSAGE=No team of ${owner} includes this account (${owner} may be a person, who has no teams), so only review requests made to the account by name apply"
else
  echo "MESSAGE=Team review requests were not searched: this account's teams could not be read (a token with the read:org scope can read them), so a PR waiting on a team of ${owner} may be missing from the queue"
fi
# The same keys, lower-cased, as the JSON array classify_filter reads.
teams_json="$(printf '%s' "$team_keys" | jq -R -s -c 'split("\n") | map(select(length > 0) | ascii_downcase)')" ||
  fail "Could not build the team list"

# --- Candidate PR numbers ---------------------------------------------------
#
# review-requested:  I'm currently in the requested-reviewers list.
# reviewed-by:        I've left a review before, possibly now stale — GitHub
#                     has no search qualifier for "stale", so every PR I've
#                     ever reviewed is a candidate and gets classified below.
# team-review-requested:
#                     a team I belong to is in the requested-reviewers list;
#                     one search per team from the step above.
truncated=""
all_nums=""

# search_prs <label> <search>: add the open PRs the search finds to all_nums,
# and <label> to truncated when it hit the limit. gh reads no stdin here, so
# the here-string that feeds the team loop below stays with its loop.
search_prs() {
  local nums
  nums="$(gh pr list --repo "$repo_arg" --state open --limit "$LIMIT" \
    --search "$2" --json number --jq '.[].number' </dev/null)" ||
    fail "The $1 search on ${repo_arg} failed"
  [ "$(printf '%s\n' "$nums" | grep -c '^[0-9]')" -ge "$LIMIT" ] && truncated="${truncated} $1"
  all_nums="$(printf '%s\n%s\n' "$all_nums" "$nums")"
}

for qualifier in review-requested reviewed-by; do
  search_prs "$qualifier" "${qualifier}:${me}"
done
while IFS= read -r key; do
  [ -n "$key" ] || continue
  search_prs "team-review-requested:${key}" "team-review-requested:${key}"
done <<<"$team_keys"

if [ -n "$truncated" ]; then
  echo "TRUNCATED=true"
  echo "MESSAGE=Search hit its limit of ${LIMIT}, so the queue is incomplete:${truncated}"
fi

all_nums="$(printf '%s\n' "$all_nums" | grep -E '^[0-9]+$' | sort -n -u || true)"

# --- Per-PR classification --------------------------------------------------
#
# gh pr view --json reviewRequests entries carry `login` for a User reviewer,
# or `name` and `slug` for a Team, where gh writes the slug as <org>/<team>
# (gh's api/export_pr.go does so in v2.20.0, v2.46.0, v2.60.0 and v2.108.0). A
# bare team slug is accepted too. $teams holds the lower-cased <owner>/<team>
# keys read above.
# gh api's own --jq cannot take --arg, so $me is threaded through a separate
# `jq --arg` pass instead of being inlined into a --jq expression anywhere in
# this script.
classify_filter='
  (.author.login == $me) as $isMine |
  (.reviewRequests // []
    | any(.[];
        (.login // "") == $me
        or ((.slug // "" | ascii_downcase) as $s
            | ($s != "")
              and ($teams | any(.[]; . == $s or . == (($owner | ascii_downcase) + "/" + $s)))))) as $requested |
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

  classified="$(printf '%s' "$info" | jq -ce --arg me "$me" --arg owner "$owner" --argjson teams "$teams_json" "$classify_filter")" ||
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
