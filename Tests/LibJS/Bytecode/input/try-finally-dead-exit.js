function deadReturn(x) {
    while (x) {
        try {
            break;
            return 3;
        } finally {
            x = 0;
        }
    }
}
deadReturn(true);

function deadBreakAfterReturn(g, h) {
    while (true) {
        try {
            return 1;
            break;
        } finally {
            g();
        }
    }
    h();
}
deadBreakAfterReturn(() => {}, () => {});

function deadBreakOuter() {
    outer: for (;;) {
        try {
            try {
                return 1;
                break outer;
            } finally {
                deadBreakOuter.inner = true;
            }
        } finally {
            deadBreakOuter.outer = true;
        }
    }
}
deadBreakOuter();

function deadBreakInForOf(items) {
    for (const item of items) {
        try {
            return item;
            break;
        } finally {
            items.length = 0;
        }
    }
}
deadBreakInForOf([1]);
