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
# MESSAGE= means a search hit its limit. A MESSAGE= about the account's teams
# appears only when it matters: the repository's owner is not read as a person
# (an organization, or a type that could not be read as User) and the teams
# could not be read, or no team of it is visible to this token, so a request
# made to one of the account's teams may be missing from the queue. It comes
# right after ME=, or after TEAMS_READ=failed when the teams could not be read.
# When the teams could not be read, TEAMS_READ=failed is printed before the
# note and the run ends with SUCCESS=false in place of SUCCESS=true, so a
# reader that checks only SUCCESS does not call the queue complete. When the
# owner type was read as User, there are no teams and no note, and the run, unless
# it fails with ERROR=true, prints REPO, ME, the JSON lines, WAITING_COUNT and
# SUCCESS=true and nothing else, except that a truncated search also prints
# TRUNCATED=true and a MESSAGE= (before the JSON lines). On any failed read,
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
# The value is not echoed back: a URL passed by mistake can carry a token. Each
# part starts with a letter, digit, "." or "_", because gh reads a leading "-"
# as one of its own options (gh repo view -b/x checks the current checkout's
# repository instead), and a part made only of dots is a path, not a name.
dots_re='(^|/)[.]+(/|$)'
valid_repo() {
  [[ "$1" =~ ^[A-Za-z0-9_.][A-Za-z0-9_.-]*/[A-Za-z0-9_.][A-Za-z0-9_.-]*$ ]] &&
    [[ ! "$1" =~ $dots_re ]]
}
valid_repo "$repo_arg" ||
  fail "The argument is not owner/name. Usage: list-waiting.sh [owner/name]"

command -v gh >/dev/null 2>&1 || fail "GitHub CLI (gh) is required: https://cli.github.com/"
command -v jq >/dev/null 2>&1 || fail "jq is required"

me="$(gh api user --jq .login)" && [ -n "$me" ] ||
  fail "Could not resolve the authenticated gh user (check: gh auth status)"

# A search in a repository that does not exist, or that this account cannot see,
# answers [] and succeeds, so without this read a mistyped name would end as an
# empty queue with SUCCESS=true. The argument is echoed back only after the
# owner/name check above; the name GitHub answers with is echoed back only when
# it passes the same check, and otherwise a fixed message without it is printed.
resolved="$(gh repo view "$repo_arg" --json nameWithOwner --jq .nameWithOwner)" && [ -n "$resolved" ] ||
  fail "Could not read the repository ${repo_arg}: it does not exist, this account cannot see it, or GitHub did not answer"
# A renamed or transferred repository still resolves under its old name; the
# search below might not, and would end as an empty queue.
if [ "$(printf '%s' "$resolved" | tr '[:upper:]' '[:lower:]')" != "$(printf '%s' "$repo_arg" | tr '[:upper:]' '[:lower:]')" ]; then
  if valid_repo "$resolved"; then
    fail "The repository ${repo_arg} is now named ${resolved}: run list-waiting.sh ${resolved}"
  else
    fail "The repository ${repo_arg} is now named something else, and GitHub's answer is not an owner/name: look it up by hand"
  fi
fi

owner="${repo_arg%%/*}"
name="${repo_arg##*/}"

echo "REPO=${repo_arg}"
echo "ME=${me}"

# --- Teams ------------------------------------------------------------------
#
# GitHub's search documentation says `review-requested:<me>` also finds a PR
# whose review was requested from a team I belong to, so no search is made per
# team. The teams are read for the classification below instead: `gh pr view
# --json reviewRequests` names such a request by the team, not by my login, so
# it counts as a request only when the team is one of mine (GET /user/teams,
# kept to the teams of the repository owner's organization).
#
# A MESSAGE= note is printed only when it matters, because only then can a
# request made to a team be missing from the queue: the owner is an
# organization and the teams could not be read, or none of its teams is visible
# to this token. A person's repository has no teams, so a run there prints no
# note. gh's own errors are not shown, because the note says what to do.
# When the teams could not be read, the run also prints TEAMS_READ=failed and
# ends with SUCCESS=false.
# The owner is treated as a person only when its type was read and is User;
# anything else (a failed read, an empty or null answer, Organization) is
# treated as an organization.
team_keys=""
teams_failed=""
if ! owner_type="$(gh api "users/${owner}" --jq .type 2>/dev/null)"; then
  owner_type=""
fi
if teams_raw="$(gh api --paginate 'user/teams?per_page=100' 2>/dev/null)" &&
  team_slugs="$(printf '%s' "$teams_raw" | jq -r --arg owner "$owner" '
    .[]
    | select(((.organization.login // "") | ascii_downcase) == ($owner | ascii_downcase))
    | .slug // empty' 2>/dev/null)"; then
  # A slug is only compared, never run or searched; one that is not a plain
  # name is left out all the same.
  while IFS= read -r slug; do
    [[ "$slug" =~ ^[A-Za-z0-9_.-]+$ ]] || continue
    team_keys="${team_keys}${owner}/${slug}"$'\n'
  done <<<"$team_slugs"
  if [ -z "$team_keys" ]; then
    # No team of the owner is visible. That matters unless the owner was read
    # as a person.
    if [ "$owner_type" != "User" ]; then
      echo "MESSAGE=No team of ${owner} is visible to this token, so a PR waiting on a team of ${owner} may be missing from the queue (a token with the read:org scope can see them)"
    fi
  fi
elif [ "$owner_type" != "User" ]; then
  teams_failed=1
  echo "TEAMS_READ=failed"
  echo "MESSAGE=The account's teams could not be read (a token with the read:org scope can read them), so a PR waiting on a team of ${owner} may be missing from the queue"
fi
# The same keys, lower-cased, as the JSON array classify_filter reads.
teams_json="$(printf '%s' "$team_keys" | jq -R -s -c 'split("\n") | map(select(length > 0) | ascii_downcase)')" ||
  fail "Could not build the team list"

# --- Candidate PR numbers ---------------------------------------------------
#
# review-requested:  I'm currently in the requested-reviewers list, by name or
#                     through a team I belong to (GitHub's search documentation
#                     says a request made to such a team appears here too).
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
if [ -n "$teams_failed" ]; then
  echo "SUCCESS=false"
else
  echo "SUCCESS=true"
fi
