---
name: korean-writing
description: "Draft, revise or diagnose Korean writing on request, including AI patterns without edits. Use fluent-korean for ordinary replies."
---

# 한국어 글쓰기와 문맥 검토

Inspired by bear2u/natural-korean-skills at 2a4f1fc (ideas only, no license; wording original).

기본 문장 규칙은 `mir-content:fluent-korean`을 따릅니다. 다만 해라체 에세이나 개조식 발표 자료처럼 장르가 요구하는
문체와 글쓴이의 말투가 산출물에서는 그 규칙보다 우선합니다. 영어 글과 영어 상투어 목록은 `mir-content:no-ai-slop`의 몫입니다.

## 요청에 맞는 방식

- **진단:** 원문을 바꾸지 않고, 발견한 문제의 위치와 우선순위, 이유를 알립니다. 한국어 AI 상투 표현을 찾아
  달라는 요청도 여기에 속합니다.
- **수정:** 진단하고 고친 뒤 다시 읽습니다. 두 방식 모두 [문맥에 따른 진단과 수정](references/contextual-revision.md)을 따릅니다.
- **초안:** 아래 순서로 씁니다.

작성 점수를 매기거나 AI가 썼는지 판정하지 않습니다.

## 메모에서 초안으로

1. 독자, 글의 목적, 장르와 보존할 말투를 정합니다.
2. 메모를 확인된 사실, 해석, 미확정 항목으로 나눕니다. 없는 사실이나 인용을 만들지 않고, 빠진 정보는
   ‘확인 필요’로 남깁니다.
3. 자격 요건, 마감일, 가격, 법규처럼 시간이 지나면 달라지는 사실은 공식 최신 자료나 사용자가 준 최신 자료로
   확인한 뒤에만 확정해서 쓰고, 출처의 날짜나 버전을 남깁니다.
4. 개요를 만들고 [장르별 기준](references/genres.md)에 맞춰 씁니다. 설치 안내, API 문서, 운영 절차, ADR과 문제 해결
   안내는 [기술 문서](references/technical-runbooks.md)를 봅니다.
5. 문맥 검토로 의미와 말투를 점검합니다. 긴 글은 요청이 있으면 [마무리 점검](references/long-form-finish.md)도 거칩니다.

2번과 3번의 사실 확인 규칙은 진단과 수정에도 적용합니다.
장르별 완료 기준을 채우지 못한 부분은 완료로 표시하지 않습니다.
