#!/usr/bin/env bash
while IFS= read -r line; do
  case "$line" in
    *'"get_state"'*)
      printf '%s\n' '{"type":"response","id":"1","command":"get_state","success":true,"data":{"sessionId":"fake-sess"}}'
      ;;
    *'"prompt"'*)
      printf '%s\n' '{"type":"response","id":"2","command":"prompt","success":true}'
      printf '%s\n' '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hi from fake pi"}]}}'
      printf '%s\n' '{"type":"agent_end","willRetry":false,"messages":[]}'
      ;;
  esac
done
