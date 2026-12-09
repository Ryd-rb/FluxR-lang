# FluxR repository alignment

This policy applies to work in either FluxR repository. Keep the accepted language and its supported behavior aligned on both default branches.

| Repository | Role |
| --- | --- |
| `Ryd-rb/FluxR` (private) | Develop experiments, prototypes, benchmark investigations and unfinished features here. Keep working notes, raw evidence and private data here or in the project's private evidence store. |
| `Ryd-rb/FluxR-lang` (public) | Showcase the language. Publish accepted implementations, supported tools, reproducible tests, maintained examples and documentation that readers can use from a public checkout. |

## Working on a change

1. Check both remotes and their current `main` revisions. Determine which files and behavior are shared and which material belongs to one repository.
2. Keep experimental work private until it has a defined public behavior, passing tests and user-facing documentation where needed. Promote the reviewed change with the tests and examples needed to use it. Review public-facing files for private links, data and working notes.
3. Apply each accepted change to both repositories, including fixes first made in public. Preserve each history and its repository-specific files. Public presentation and private experiment material may differ. Never mirror an entire repository to promote a feature.
4. Before calling shared work complete, compare the affected shared files and run equivalent checks from each checkout. Record both revisions, test results and any intentional differences. For a publication task, push normally to each `main` and verify both remote heads. Report any outstanding difference as unfinished work.

Maintain this policy at the same path with identical contents in both repositories. Each root `AGENTS.md` directs agents here.
