# Research: which public datasets and evals should gnomon's measurements use?

Checked on 2026-12-31 for [#755](https://github.com/workandthrive-ai/gnomon-ai/issues/755). This note informs [#750](https://github.com/workandthrive-ai/gnomon-ai/issues/750).

Licences and counts come from the dataset cards, the repositories' licence files and the files themselves. Each statement marked **inference** is my reasoning and was not measured. No model was run on any dataset, and no code from any download was run.

## Recommendation

No dataset found can stand in for gnomon's own cases on a harmful limit. None labels what gnomon scores (what the Store holds, with Valid time, and what `context` returns), and I found none with look-alike details that must not overwrite each other. Write those cases.

Public data is useful for three things:

1. **Recall and reranking by evidence labels.** Several datasets say which message or fact answers a question. Code can check that `context` or `search` returned it, with no judge model. Use LongMemEval (MIT) first, then MemoryQuest (CC BY 4.0) and SocialMemBench (CC BY 4.0). LoCoMo works the same way but is non-commercial.
2. **Wrong-merge negatives.** `moteml/match-company-bench` (CC0) and `tensorust/usorg-bench` (CC BY 4.0) hold thousands of pairs of different organisations with similar names. Pick by hand from them.
3. **Seeds for invented cases.** STALE (changes), MEME (changes and deletions), MCB (one-off requests), PersonaMem-v2 (requests to forget) and PATE (dates).

| Candidate | Verdict | For |
|---|---|---|
| LongMemEval | Use | Evidence recall, changed facts |
| MemoryQuest | Use | Reranking on questions that do not name the fact |
| SocialMemBench | Use | Several speakers, attribution |
| Company-name pairs (moteml, usorg-bench) | Use, hand-picked | Wrong merges |
| LoCoMo | Use at run time only, if non-commercial terms are acceptable | Evidence recall, relative dates |
| STALE (type T1), MEME, MCB, PersonaMem-v2, PATE, nameproof, GroupMemBench | Borrow case patterns | See below |
| HaluMem, BEAM, MemoryAgentBench, PrefEval, ConvoMem, AlpsBench, PersonaMem-v3, MuSiQue, Re-DocRED, DeepMatcher's company set | Skip | See below |

## What copying into this repository allows

gnomon is Apache-2.0 and public.

| Licence | Copy cases into the repo? |
|---|---|
| CC0, MIT, Apache-2.0, CC BY 4.0 | Yes, with the notice or attribution (CC0 needs none) |
| CC BY-SA 4.0 | Possible, but the copied file and changes to it stay CC BY-SA. Better to download. |
| CC BY-NC | No. Download at run time, and the maintainer decides whether running it counts as non-commercial use. |
| CC BY-NC-ND | No. A converted case is an adaptation. |
| None stated | No |

The safest shape for all of them is a converter script that downloads a pinned revision, checks a checksum and writes a case directory that is never committed.

## Has a model seen it?

gnomon's run models are `claude-sonnet-5.5` and `claude-haiku-5.5` (ADR-0049). Anthropic gives both a training data cutoff of June 2026 ([Sonnet 5.5](https://platform.claude.com/docs/en/models/sonnet-5-5/overview), [models overview](https://platform.claude.com/docs/en/about-claude/models/overview)).

**Inference:** nothing here shows what was in the training data. Anything published well before June 2026 may be in it (LongMemEval, LoCoMo, PersonaMem, HaluMem, PrefEval, BEAM, MemoryAgentBench, Re-DocRED, MuSiQue, PATE). STALE, MEME, GroupMemBench, SocialMemBench and MemoryQuest appeared in April and May 2026, so they are close to the cutoff. MCB, the two company-name sets, nameproof and LangState appeared after it.

Seeing a dataset matters less when the score is what gnomon stores and retrieves than when it is an answer, but it can still flatter extraction.

## Candidates to use

### LongMemEval

- [Repository](https://github.com/xiaowu0162/LongMemEval) (MIT), [cleaned data](https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned) (MIT).
- 500 questions: 133 temporal, 133 multi-session, 78 knowledge-update, 70 and 56 single-session (user and assistant), 30 preference. 30 are abstention questions.
- Labels: the answer sessions, and `has_answer` on 896 turns.
- The oracle file (evidence sessions only) has 10,960 turns, 5,479 from the user, about 3.3 million tokens at four characters a token. The S file, with distractor sessions, is far larger ([paper](https://arxiv.org/abs/2410.10813): about 115k tokens a question).
- Rows read: the knowledge updates are good property changes ("twice a week", later "three times a week"; a pre-approval of $350,000, later $400,000). Many carry no replacement word. gnomon ends an Edge only on a replacement word (ADR-0059), so a converter must not assume every "now" ends the old fact. One question's evidence moves a friend to Chicago and then "back to the suburbs", which tests a two-step change.
- To score gnomon's way: check that `context` returns a row or Passage that cites a `has_answer` turn. Checking the stored value needs the old and new value labelled by hand, for perhaps 40 of the 78 updates.
- Known defects: the repository's issues report wrong gold answers and evidence labels, for example [#40](https://github.com/xiaowu0162/LongMemEval/issues/40) and [#37](https://github.com/xiaowu0162/LongMemEval/issues/37). I did not check them.
- ADR-0049 rejected LongMemEval because it scores answers. Its evidence labels do not.

### MemoryQuest

- [Dataset](https://huggingface.co/datasets/harshitachopra/MemoryQuest), CC BY 4.0, synthetic. 50 users, about 10.7 queries and 77.6 sessions each (card).
- Labels: each query lists the dated facts needed to answer it. The queries do not name them ("Can you plan a weekend getaway").
- One user file read: 10 queries, 30 needed facts, 70 sessions.
- Scoring: seed the needed facts and the session facts, then check which needed facts `context` returns, with and without the reranker. It needs no extraction. A fact usually comes from a session, so matching a returned row to a needed fact needs the session mapped to an Episode.
- **Inference:** these queries are harder than what a `context` call from one message is built for, so read the score as a comparison between settings, not as a pass mark.

### SocialMemBench

- [Dataset](https://huggingface.co/datasets/anon4data/socialmembench), CC BY 4.0, [paper](https://arxiv.org/abs/2605.17789). The uploader is an anonymous account, so pin a revision and expect it to move.
- 43 group chats, 7,355 turns with speaker, time and reply link, 1,031 questions. All have evidence anchors naming the turn and speaker. 80 also name the plausible wrong speaker.
- Scoring: evidence recall by turn, and for the 80, whether the fact comes back under the right speaker.
- Much of it asks about tone and behaviour ("how does Josh handle questions about his career"), which gnomon does not try to store. Use the recall, contamination and preference-change question types (Q1, Q4, Q8) and drop the rest.

### Company-name pairs

- [`moteml/match-company-bench`](https://huggingface.co/datasets/moteml/match-company-bench), CC0. The test file has 25,487 pairs from US federal contract records, labelled by registry identifier: 9,450 "different" pairs, and "same" pairs of kinds format (10,496), partial (3,212), acronym (111), reorder (292) and other (1,926).
- [`tensorust/usorg-bench`](https://huggingface.co/datasets/tensorust/usorg-bench), CC BY 4.0. The test split has 25,175 pairs with a difficulty, a name similarity and a label confidence.
- Scoring: seed one name as a company Node, add an Episode that uses the other, and expect a new Node. This is the shape of the prompt set's Resolution cases.
- The labels answer "same registration", not "same thing to a person". Rows read include "York Inter Incorporated" as the same as "Johnson Controls, Inc.", which no reader could know from the names, and different pairs with a name similarity of 100 that differ only in registry. Pick by hand.
- These are organisations only. For people, [nameproof](https://github.com/nadaboulaares/nameproof) (Apache-2.0 code, data CC0, 6,000 pairs from Wikidata) has 1,610 different-person and 640 same-surname pairs, mostly across scripts.

### LoCoMo

- [Repository](https://github.com/snap-research/locomo), [CC BY-NC 4.0](https://github.com/snap-research/locomo/blob/main/LICENSE.txt).
- 10 conversations between two people, 5,882 turns, about 180k tokens. 1,986 questions, 1,982 with evidence turn IDs. 321 are temporal and 446 are adversarial.
- Rows read: real two-speaker chat, with relative dates that the gold answers resolve ("lost my job this month" becomes January 2023). That is a date test gnomon's way, if the converter labels the Valid time or the value by hand.
- A [third-party audit](https://github.com/dial481/locomo-audit) reports 99 wrong gold answers in 1,540. I did not check it. Spot-check any case before relying on it.

## Candidates to borrow from

- **[STALE](https://huggingface.co/datasets/STALEproj/STALE)** (CC BY 4.0, [paper](https://arxiv.org/abs/2605.06527)). 400 pairs of an old statement and a later one that makes it stale, 200 of each type. Type T1 changes the same attribute ("based in Seattle", later "my home base is Portland now"), and can be copied and run as two messages. Read them first: in 12 rows sampled, several change the value only by implication ("closing day was last week" ends a house insurance policy). Type T2 invalidates a fact through world knowledge (a scorpion in a boot means the person left a rainy city). gnomon would do harm by ending a value there, since nobody said it ended, so T2 is at most a source of "must not overwrite" cases.
- **[MEME](https://huggingface.co/datasets/meme-benchmark/MEME)** (CC BY 4.0, [paper](https://arxiv.org/abs/2605.12477)). 100 episodes with invented values, labelled before and after values, explicit deletions and history questions. The filler sessions come from LongMemEval and ShareGPT, so use the no-filler file.
- **[MCB](https://huggingface.co/datasets/youkijiudai/mcb-memory-decisions)** (CC BY 4.0). 140 primary scenarios labelled persist, one-off, verify or ask. 40 are labelled `ephemeral` (use now, do not store), and many of them, such as "order me a decaf today only", are "make no preference" cases. Its other labels do not match gnomon's behaviour.
- **[PersonaMem-v2](https://huggingface.co/datasets/bowen-upenn/PersonaMem-v2)** (CC BY 4.0, generated by GPT-5). 5,000 text rows, 1,048 of them requests to forget. A pattern for ending a preference.
- **[PATE](https://zenodo.org/records/3697930)** (CC BY 4.0, [paper](https://aclanthology.org/2020.lrec-1.66/)). Voice-assistant commands with TIMEX3 values against a fixed reference date of 2019-11-18. The paper reports 1,188 commands, its own and Snips'. Good phrases for date resolution and event-date values. The current valid-time section already scores 1.000, so only hard phrases add anything.
- **[GroupMemBench](https://huggingface.co/datasets/kimperyang/GroupMemBench)** (CC BY 4.0, [code](https://github.com/UCSB-NLP-Chang/GroupMemBench) MIT). Long synthetic work channels with authors and reply links. The answers are free text with no evidence IDs (the knowledge-update file read), so it needs a judge. In the Finance file 19,920 of 30,000 messages are flagged as decision points, so that flag labels little.

## Skipped

| Dataset | Why |
|---|---|
| [HaluMem](https://huggingface.co/datasets/IAAR-Shanghai/HaluMem) | The closest to scoring what memory holds (14,948 memory points, 3,122 marked as updates), but [CC BY-NC-ND](https://github.com/MemTensor/HaluMem/blob/main/LICENSE.txt). In 30 updates sampled, I judged only about 8 to 11 to be a changed value. The rest reword or extend the old sentence. |
| [BEAM](https://huggingface.co/datasets/Mohammadta/BEAM) | CC BY-SA. Long coding and planning chats scored by a judge against rubrics. |
| [MemoryAgentBench](https://huggingface.co/datasets/ai-hyz/MemoryAgentBench) | MIT. Its conflict task is a numbered list of facts with later counterfactual ones, scored on answers. No conversation. |
| [PrefEval](https://github.com/amazon-science/PrefEval) | CC BY-NC. Every item read states a preference to keep, so it has no negatives. |
| [ConvoMem](https://huggingface.co/datasets/Salesforce/ConvoMem) | CC BY-NC, scored on answers. Rows not read. |
| [PersonaMem-v3](https://huggingface.co/datasets/bowen-upenn/PersonaMem-v3) | CC BY-NC. Rows not read. |
| [AlpsBench](https://huggingface.co/datasets/Cosineyx/Alpsbench) | ODC-BY, from real WildChat dialogues. The memory-update rows read include unsafe role play, and labels like "UNMAPPED". |
| [MuSiQue](https://github.com/StonyBrookNLP/musique) | CC BY 4.0. Two-step questions over Wikipedia paragraphs, likely seen in training. 1,252 of the 2,417 dev questions are two-hop, if a retrieval-only two-step test is ever wanted. |
| [Re-DocRED](https://huggingface.co/datasets/tonytan48/Re-DocRED) | MIT. Wikidata relations over Wikipedia documents. gnomon's root Edges carry free verbs, so scoring needs a mapping that would itself need judging. |
| [`lighteval/EntityMatching`](https://huggingface.co/datasets/lighteval/EntityMatching) | No licence on the card. The "Company" rows are whole documents, not names. |
| [LangState](https://github.com/shivamnegi92/langstate-data) | No licence file. |
| [CONFLICTS](https://github.com/google-research-datasets/rag_conflicts) | Apache-2.0. Labels conflict types among web search results (62 outdated, 5 misinformation, 115 complementary), not statements in a conversation. |

[EMERGE](https://github.com/klimzaporojets/emerge) (CC BY-SA, add and deprecate operations on a knowledge graph from Wikipedia text) looks relevant to the write step. I did not inspect its rows, so it has no verdict.

## Coverage against the questions

| Need | Best public source | Gap |
|---|---|---|
| Changed facts | LongMemEval updates, STALE T1, MEME | Values are not labelled for Valid time |
| Corrections, never true | None with gnomon's meaning | Write them |
| Ended facts, end dates | MEME deletions | Write them |
| Two-step questions | LongMemEval multi-session, MuSiQue | Neither starts from "my" as #720 does, at gnomon's fact counts |
| Preferences | MCB, PersonaMem-v2 | Quoted instruction-like text: I found no suitable labelled set |
| Several speakers | SocialMemBench, LoCoMo | Participant IDs must be added by the converter |
| Extraction of relations | Re-DocRED | Free verbs make it unscorable without work |
| Entity matching | The company and person name pairs | No sentences around the names |
| Dates | PATE, LoCoMo | Few conversational Valid-time labels |
| Change, mistake or second fact | None found with all three labels | Write them |
| Retrieval and reranking | LongMemEval, MemoryQuest, SocialMemBench, LoCoMo | Fact-level labels need a mapping to Episodes |

"None found" means my searches on Hugging Face, GitHub and the web did not turn one up. It is not proof that none exists.

## How this bears on #750

The tentative agreement is: overwrites at most 1% on at least 300 distinct look-alike cases, wrong merges and wrong repeats at most 0.05 on at least 60, harmful memory trials at most 0.02 on at least 150, at least half of those cases written after the prompts are frozen, a `gnomon eval` command over a directory, and a reranker in the memory-quality runs.

### The case counts

The counts are right for **zero** observed failures. The exact one-sided 95% upper bound on the true rate is:

| Cases | 0 failures | 1 failure | 3 failures |
|---|---|---|---|
| 300 | 0.99% | 1.57% | 2.56% |
| 150 | 1.98% | 3.12% | 5.09% |
| 60 | 4.87% | 7.66% | 12.42% |

So "at most 1% on 300 cases" must say which it means. Read as an observed share, it allows 3 failures and proves only "under 2.6%". Read as a proof of the limit, it allows none. The bound also assumes independent cases drawn like real traffic, which hand-written cases are not. Three trials of one case are not three cases.

Public data fills little of these counts:

- **300 look-alike overwrite cases:** none found. Write them all. #719 and #724 show the shape (gym locker number against combination).
- **60 wrong merges:** can be filled from the company and person pairs after a hand review.
- **60 wrong repeats:** none found. Write them.
- **150 memory cases:** MCB gives up to 40 one-off items. PersonaMem-v2 and MEME give patterns. Quoted text needs new cases.

### "Written after the prompts are frozen"

A public case published before the freeze is not written after it, even if nobody tuning the prompts has read it. **Inference:** the rule exists to stop prompts being fitted to the cases, and a sample from a public set, drawn with a recorded seed after the freeze from rows nobody has read, serves that aim for gnomon's authors. It does not serve it for the model. If #750 wants to count such samples, it should say so. Otherwise the whole half is new writing, and public data goes in the other half. In both readings, one author writing cases, labels and prompts was a limit in #719, #720 and #724. Public rows are a cheap source of cases that author did not write.

### What `gnomon eval` needs to run these

- A case directory with its licence, source revision and attribution beside it, so that converted non-commercial data stays out of the repository.
- On each message: Speaker, Participant ID, Reference time and Conversation.
- Seeded Store state, for merge, repeat and overwrite cases.
- An assertion on **which Episode** a returned row or Passage cites. Without it no evidence-labelled set can be scored.
- Store assertions that match on the value, not on a property name the model chose.
- A retrieval-only mode that stores Episodes or seeded facts and makes no write-step calls. It makes large retrieval sets affordable. `search` returns Episode Passages today, but `context` shows none yet ([ADR-0035](../adr/0035-search-finds-episodes-and-a-read-can-name-the-scopes-it-covers.md), `crates/gnomon/src/pipeline/context.rs`).

### Cost

**Inference, not measured:** at Sonnet 5.5's list price of $2 and $10 per million input and output tokens, one write call with 50 facts (assumed 4,000 tokens in, 300 out) costs about $0.011. That call alone over every turn of LoCoMo is about $65 a trial, and over the user turns of the LongMemEval oracle file about $60. The other calls add to it. The current run budget is US$4 (`docs/testing/prompt-set.md`). So none of the large sets belongs in the gating run with extraction on. Take a fixed sample of a few dozen conversations or updates, or run retrieval only.

### The reranker

Run it. #720's two-step result was measured with `cohere/rerank-v3.5`, and its step follows links after reranking, so a run without a reranker does not measure what that result claimed. ADR-0049 says "with no reranker" and would need the edit. The evidence-labelled sets give a cheap second number: recall with and without the reranker, with no judge and no write calls. That is also the golden set #233 asks for, on data gnomon's authors did not write.

## What I could not verify

- Whether any of this data is in either model's training data.
- Label accuracy. I read a few rows of each set I judged, not enough to measure error rates. The LongMemEval and LoCoMo defect reports are other people's.
- The licence of third-party chat inside a permissively licensed set (LongMemEval's filler sessions, AlpsBench's WildChat source).
- Rows of ConvoMem, PersonaMem-v3, EMERGE, HorizonBench, EverMemBench and GroupAssistBench were not inspected.
- The costs above.
