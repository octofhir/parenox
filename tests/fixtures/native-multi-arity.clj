(ns portable.multi-arity)

(defn choose
  "Fixed branches win before trying the variadic branch."
  ([] :zero)
  ([x] [:fixed x])
  ([x & xs] [:variadic x xs]))

(prn [(choose) (choose "x") (choose "x" nil "y")])
(prn *command-line-args*)

(let [make (fn [left right]
             (fn choose-local
               ([] (choose-local left))
               ([x] [:left x left])
               ([a b] (fn [] [:right a b right]))))
      choose (make "outer" "inner")
      delayed (choose 3 4)]
  (prn [(choose) (choose 0) (delayed)]))

(prn ((fn sum
        ([n] (sum n 0))
        ([n acc] (if (< 0 n) (recur (- n 1) (+ acc n)) acc)))
      5000))
(prn ((fn
        ([] :zero)
        ([n & xs] (if (< 0 n) (recur (- n 1) xs) xs)))
      2 :a :b))
(prn ((fn ([x & xs] xs) ([] :zero)) 1))
