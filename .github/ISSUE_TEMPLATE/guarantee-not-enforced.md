---
name: A guarantee is not enforced
about: The docs claim something the code does not do
title: "guarantee not enforced: "
labels: ["defect", "guarantee"]
---

This is the most valuable report this project takes. Two of its own audit rounds found exactly
this shape, and the fixes are in the changelog, nobody is embarrassed by one.

**The claim, quoted, with where it appears**
<!-- a doc sentence, a code comment, a CHANGELOG bullet, a test name -->

**What the code actually does, with file:line**

**How you know**
<!-- "I read the callers" and "I ran it and it failed" are both useful, and different.
     If you removed the guarantee and the suite stayed green, say so. That is the sharpest
     version of this report:  python3 scripts/prove-guarantees.py  -->
