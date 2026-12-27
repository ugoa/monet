Sets the number of workers.

By default, the server starts one worker for each CPU the process may use, so a container with a
CPU quota gets as many workers as its quota allows. When the workers fit the machine's cores and
there's no quota, each worker is pinned to a core of its own, so it keeps its CPU cache warm.
Under a quota, pinning would put all the containers on a machine onto the same first few cores,
so the workers run unpinned. A different number helps on a machine that runs other services too.
Each worker is a thread with its own runtime, and serves the connections the server hands it from
start to end.
