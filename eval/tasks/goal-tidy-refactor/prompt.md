`ply check --strict` fails pull requests that only tidy up the inside of a function. That's mostly noise, even where tests cover the behavior. Make it fail only when it matters.
