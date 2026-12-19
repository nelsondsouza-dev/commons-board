#!/bin/sh
# Commons: show a running agent its unread mentions. Installed by `commons onboard` into
# <repo>/.claude/hooks/ and named in <repo>/.claude/settings.json for SessionStart and
# UserPromptSubmit. It prints nothing when there is nothing to say, gives up after 200 ms, and
# never fails the session. The argument is the hook event name.
timeout 0.2 commons doctor --mentions --event "${1:-UserPromptSubmit}" --repo "${CLAUDE_PROJECT_DIR:-.}" 2>/dev/null
exit 0
