# Software Factory
## Problem statement
### Unattended work
Keeping agents busy by hand-prompting them becomes a non-trivial problem when one have sufficient amount of resources (few subscriptions or cheap local or chinese models)
A lot of work can be done completely autonomously, sometimes it's harder to track it than to actually do it.
### Fight slop
Models are trained to accomplish tasks and this is their only priority, quality of both product and codebase will always come second. 
## Rationale
Concept of a software factory becomes popular this year, people are saying the future of software production lies in building a tuning this factories as opposed to directly building a product. 
- [podcast](https://www.youtube.com/watch?v=e_7F8LrvW4A)
- [dex on software factories, recent](https://www.youtube.com/watch?v=-NFMsM2y0Vk)
- [dex on software factories, 2025](https://www.youtube.com/watch?v=Ib5GBkD555M)

### Pre-ai software factory
From dex slide, this is how pre-ai software factory looked like:

```mermaid
flowchart TB
    subgraph org["Company"]
        direction TB
        ceo["CEO / Vision"] ~~~ pm["Product Managers"] ~~~ eng["Engineers"]
    end

    todo["stuff to do"]
    build["someone builds the thing"]
    pr["Pull request"]
    prod["PROD"]
    monitoring["MONITORING"]
    users["USERS"]

    eng --> todo --> build --> pr
    pr -- "rollout / deployment" --> prod
    prod --> users
    prod --> monitoring
    users -- "complaints<br/>feature requests" --> org
    monitoring -- "incidents" --> org

    autotest["automated testing"]
    manualtest["manual testing<br/>e.g. browser"]
    build -.- autotest
    build -.- manualtest

    ci["ci/cd checks<br/>unit testing<br/>static scanning<br/>security checks"]
    htest["human tests the change"]
    hreview["human reviews the change"]
    pr -.- ci
    pr -.- htest
    pr -.- hreview
```
12 Factors for factories from the same talk:

9. Feature flag system, let models experiment: PostHog, Statsig, LD, whatever
10. Eval changes to the factory, collect sessions and analyze them continuously
11. centralize everything
  - product specs
  - prompts
  - design
  - plans
  - sessions
  - changes
12. software factory is a building blocks, not something you can buy 

### Splitting goals
Splitting the work between sevreal agents with different possibly conflicting objectives might improve overall output.
Tricks like **hiding tests and scenarios** help fighting brute-force solutions and overfitting designs.

### How a factory works:
1.  Intake — signals (customer feedback, bugs, business requirements) become work items.
2.  Specify — intent becomes a spec, acceptance criteria and scenarios.
3.  Dispatch — an orchestrator splits work into tasks and gives each agent an isolated workspace (git worktree, VM or container).
4.  Build — agents edit, run tools and iterate on feedback.
5.  Verify — tests, hidden scenarios, judge agents, reviewer agents, simulated dependencies.
6.  Integrate — merge queue, conflict resolution, CI.
7.  Ship and observe — deploy, monitor, roll back; failures re-enter as new signals.
8.  Improve the factory — humans tune specs, harnesses and verifiers, not the product code, traces analysis

### Critical elements to decide on:
1. **Tasks pool or a queue**
   issue tracker, kanban board, DAG with deps, priority queue
2. **Distrobuted memory** 
   Hanesses maintain memory about a project in it's private dirs, it needs to be replaced with something that works in a distributed setting
3. **Pipelines**
   We need to specify statically or dynamically as part of planning, how we should spread the work between agents, what artifacts is being handed from one agent to another and how feedback works
4. **CI and merge queue**
5. **Some coordination mechanism**
   QA agent and Dev are working concurrently, how do they converge on API tests are written against? If they lack coordination, they will build the same thing twice.
   Do all agents get their own branches? or each work item is being worked on sequentially and shared the branch? do we actually need parallelisation at all?
6. **Feedback**
   Work items should come from somewhere inside the system, not just external world. 
   - Technical debt
   - Autonomous performance monitoring
   - Exploratory testing
   - Background architectural supervision
7. **Infrastructure**
  - Agents supervision. They tend to randomly stuck, we need a stupid agent that bumps them
  - Resource provisioning. Disk space, CPU and memory on a host should be controlled
8. **Observability**
   We need to be able to reliably tell about the state of the system, what is being worked on, where input is needed etc
9. **Human in the loop**
   How do we ping a human
10. **Resource management over time**
    Background activities like exploratory and perf testing not only burn tokens, they also trigger other agents. We need a way to configure the burn rate, otherwise we will spend all tokens on non-priority work in one day. Need to think in terms of *back and forth pressure*. 

### Pipelines
Just for example, [talk by Rich on design](https://www.youtube.com/watch?v=c5QF2HjHLSE&t=3257s): 
1. **Describe.** Write down the situation as it is reported: bugs, feature requests, complaints. Don't jump to a solution yet. *Artifacts:* a description and a glossary of terms, so everyone uses the same words.
2. **Diagnose.** Find the actual cause behind the symptoms. Form several hypotheses and test them, ideally one at a time.
3. **Delimit.** Write a short, precise **problem statement**: the unmet objective and its cause, with no solution in it. Decide what is in and out of scope.
4. **Direction.** Choose a strategy. Compare the approaches in a **decision matrix**: approaches as columns, criteria as rows, with the trade-offs written in the cells. Always include the status quo as one column.
5. **Design (implementation).** Make a second, finer decision matrix to choose how to implement the chosen direction. Then make a plan.
6. **Dev.** Build it. If you learn something new along the way, go back to an earlier phase.

Flows like this should be representable as pipelines.
