import {createSearch} from "./search.js";

const promise = fetch("./data/toakue.json")
    .then((response) => response.json())
    .then(createSearch)
    .then(({search}) => ({search}))
    .catch(() => ({err: "couldn't load the dictionary"}));

onmessage = async (e) => {
    const result = await promise;
    if (result.err) {
        postMessage(result);
        return;
    }
    postMessage(result.search(e.data.q));
};
