import sys
if set(sys.argv[1:]) & {"--status", "--toggle", "--daemon"}:   # fast path: no GTK import (panels poll --status)
    from .daemon import cli
    sys.exit(cli(sys.argv[1:]))
from .app import main
sys.exit(main())
