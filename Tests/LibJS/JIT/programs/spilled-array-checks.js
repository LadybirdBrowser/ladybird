// The loop can read values[column] before it starts. A store through a row that aliases values
// must make the next iteration read it again, even when the checks read their inputs from slots.
function fillColumn(rows, values, factors, column, skip) {
    for (let i = 0; i < rows.length; ++i) {
        if (rows[i] !== skip) rows[i][column] = values[column] * factors[i];
    }
}

const rows = Array.from({ length: 4 }, () => new Array(4));
const values = [1, 2, 3, 4];
const factors = [2, 4, 6, 8];
for (let i = 0; i < 3000; ++i) fillColumn(rows, values, factors, 2, rows[3]);

rows[1] = values;
fillColumn(rows, values, factors, 2, rows[3]);
console.log(rows.map(row => row[2]).join());

fillColumn(rows, values, factors.slice(0, 3), 1, rows[1]);
console.log(rows.map(row => row[1]).join());
