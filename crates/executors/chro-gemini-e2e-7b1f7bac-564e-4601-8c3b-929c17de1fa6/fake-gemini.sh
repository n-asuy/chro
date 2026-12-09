#!/usr/bin/env bash
printf '%s\n' "$@" > "$FAKE_ARGV_FILE"
prompt=$(cat)
printf '%s\n' '{"type":"init","timestamp":"2026-09-14T04:26:41.909Z","session_id":"2edee550-b61f-4555-a36e-742470e9137e","model":"auto"}'
printf '{"type":"message","timestamp":"t","role":"user","content":"%s"}\n' "$prompt"
printf '%s\n' "trust=$GEMINI_CLI_TRUST_WORKSPACE"
printf '%s\n' '{"type":"tool_use","timestamp":"t","tool_name":"run_shell_command","tool_id":"run_shell_command__call_1","parameters":{"command":"ls","description":"List files"}}'
printf '%s\n' '{"type":"tool_result","timestamp":"t","tool_id":"run_shell_command__call_1","status":"success","output":"hello.txt\nREADME.md"}'
printf '%s\n' '{"type":"message","timestamp":"t","role":"assistant","content":"O","delta":true}'
printf '%s\n' '{"type":"message","timestamp":"t","role":"assistant","content":"K","delta":true}'
printf '%s\n' '{"type":"result","timestamp":"t","status":"success","stats":{"total_tokens":42,"tool_calls":1}}'
