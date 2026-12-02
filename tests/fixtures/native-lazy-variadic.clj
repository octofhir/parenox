(ns portable.lazy-variadic)

(defn step [x]
  (prn [:step x])
  x)

(defn rest-only [& xs]
  (prn :body)
  :unused)

(defn need-two [a b & xs]
  (prn [:body a b (nil? xs)])
  :unused)

(defn overload
  ([] :fixed-zero)
  ([x] [:fixed-one x])
  ([x & xs] [:variadic x (first xs)]))

(prn [:rest-only (apply rest-only (map step '(0 1 2 3 4 5)))])
(prn [:two (apply need-two (map step '(0 1 2 3 4 5)))])
(prn [:prefix-one (apply need-two :a (map step '(0 1 2 3 4 5)))])
(prn [:prefix-two (apply need-two :a :b (map step '(0 1 2 3 4 5)))])
(prn [:exact-two (apply need-two (map step '(0 1)))])
(prn [:fixed-zero (apply overload (map step nil))])
(prn [:fixed-one (apply overload (map step '(7)))])
(prn [:var-overload (apply overload (map step '(8 9 10 11)))])

(defn select-rest [a b & xs]
  (prn [:body a b])
  xs)

(let [m (map step '(0 1 2 3 4 5))
      r (apply select-rest :a :b :prefix m)]
  (prn :returned)
  (prn [:tail (first r) (second r) (first m) (first (nnext r)) (first (nnext r))]))

(let [m (map (fn [x]
               (when (or (= x 0) (= x 31) (= x 32))
                 (prn [:vector-step x]))
               x)
             [0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17
              18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34])
      r (apply (fn [x & xs] xs) m)]
  (prn [:vector-first (first r)])
  (prn [:vector-count (count r)]))

(defn sees-rest? [x & xs]
  (prn [:read x (first xs)])
  [])

(prn [:composed (apply (complement sees-rest?) (map step '(0 1 2 3 4 5)))])

(let [m (map step '(0 1 2 3))
      r (apply select-rest :a :b :first-prefix :second-prefix m)]
  (prn :returned-four)
  (prn [:tail-four (first r) (second r) (first (nnext r))
        (first (next (nnext r))) (first m)]))
