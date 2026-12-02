(ns portable.reduce)

(prn [:sources (reduce + [1 2 3])
      (reduce + '(1 2 3))
      (reduce + 10 [1 2 3])
      (reduce + 10 '(1 2 3))
      (reduce + nil)
      (reduce + 10 nil)])

(let [init (reduced :initial)
      step (fn
             ([] (prn :zero-call) (reduced :empty))
             ([acc x] (prn :step-call) (+ acc x)))
      empty-result (reduce step [])
      untouched (reduce step init '())
      singleton (reduce step [init])]
  (prn [:no-steps (reduced? empty-result) (unreduced empty-result)
        (= init untouched) (= init singleton)
        (reduce nil :unused []) (reduce nil '(:single))]))

(let [r (reduced :wrapped)]
  (prn [:wrappers (= r (ensure-reduced r))
        (= r (reduced :wrapped))
        (reduced? (ensure-reduced :wrapped))
        (reduced? (unreduced (reduced r)))
        (unreduced (unreduced (reduced r)))
        (unreduced :plain)]))

(defn stop-at-three [acc x]
  (prn [:step x])
  (if (= x 3) (reduced (+ acc x)) (+ acc x)))

(prn [:stopped-list (reduce stop-at-three '(1 2 3 999))])
(prn [:stopped-vector (reduce stop-at-three 10 [3 999])])
(prn [:one-unwrap (reduced? (reduce (fn [_ x] (reduced (reduced x))) nil [1]))])
(prn [:nil-result (reduce (fn [_ item] (reduced nil)) true [0])])

(defn add-inner [acc n]
  (let [fold reduce
        subtotal (fold (fn [sum x]
                         (if (= x n) (ensure-reduced (+ sum x)) (+ sum x)))
                       0 [1 2 3])]
    (+ acc subtotal)))

(let [fold clojure.core/reduce]
  (prn [:nested (fold add-inner 0 [1 2])]))
