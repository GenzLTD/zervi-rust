# 简历 / 岗位对拍样本

一份职位目录，五份简历。公司都是澄海科技，地点都是深圳，差别只在岗位正文。

zervi 用词面，门槛 0.15，过不了就是 `no_fit`。Tatha 对目录里每一条做模型打分，再返回前几名，没有这道门槛。下面每份简历只问一个问题。

| 简历 | 问的问题 | zervi 词面（只对这 4 条） |
| --- | --- | --- |
| `01-same-words-backend.txt` | 用了岗位里的原词，两边应把 Python 后端放第一 | 只过 pair-py（0.774） |
| `04-same-words-ml.txt` | 同上，换一个岗位，避免总是命中第一条 | 只过 pair-ml（0.759） |
| `02-paraphrase-backend.txt` | 说的是同一件事，但不用 FastAPI、PostgreSQL、Redis 这些词。zervi 应 `no_fit`；Tatha 若读懂服务端、落表、通行证、排队任务，应把 pair-py 放第一 | 四条都低于 0.15，最高 0.028 |
| `03-trap-pm-copies-api-words.txt` | 人是在写说明、画草图、核对交付，笔记里抄了接口词，自己不实现。zervi 只会留下 pair-py；Tatha 应把产品经理排在 Python 后端前面 | 只过 pair-py（0.254），产品经理 0.036 |
| `05-unrelated.txt` | 小学语文老师。zervi 应 `no_fit`；Tatha 仍会给出一份排序 | 四条都低于 0.15 |

职位全文在 `jobs/catalog.json`。Tatha 的 `mock.py` 与这 4 条描述相同。zervi 要灌库时用 `jobs/seed-zervi.json` 调 `POST /v1/jobs/seed-demo`。

本机 `genzltd` 里还有 demo-1 到 demo-6。它们不在这张表里，留着会掺进 zervi 的结果。对拍前库里只留这 4 条。

明细在 `expected-lexical.json`。那是词面公式的离线分，不是 Tatha 的预期名次。
