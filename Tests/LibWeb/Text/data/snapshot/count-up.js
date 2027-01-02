(() => {
    const counts = [];
    let count = 0;
    window.countUp = () => counts.push(++count);
})();
